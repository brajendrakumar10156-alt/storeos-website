//! Live GPS ping ingestion with rate-limit, pure-integer anti-spoof, EMA speed/ETA,
//! Zero-KV Hub broadcast, D1 write coalescer & deduplicated geofence triggers (`storeos-tracking`).

use crate::anti_spoof::{evaluate_ping, smooth_speed_cms, SpoofCheckConfig};
use crate::errors::TrackingModuleError;
use crate::eta_engine::estimate_eta;
use crate::geo_e7::{is_point_in_polygon_i128, is_point_in_radius_m, CoordE7};
use crate::hub_coalescer::{build_coalesced_task_pos_stmt, CoalescerConfig, CoalescerState};
use crate::hub_controller::LiveHubController;
use crate::models_fleet::DeliveryTaskDto;
use crate::models_telemetry::{
    CoalescedHubPing, GeofenceTriggerKind, PingEvalResult, PingStatus, TrackPingInput,
};
use crate::repository_tasks::TasksRepository;
use crate::service_dispatch::ensure_task_rider_owner;
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::{DomainEvent, EventSink};
use storeos_kernel::locking::RateLimiter;
use storeos_kernel::types::{
    DeliveryTaskId, EngineError, GeofenceZoneId, GpsPingId, LinearizableKey, RequestContext,
    RiderId, UlidId,
};
use storeos_mod_common::{
    commit_with_outbox, guard_write, row_bool, row_i64, row_opt_str, OutboxMutation,
};
use storeos_stock_location::geo_ops::get_location_geo;

const PING_MAX_PER_WINDOW: u32 = 30;
const PING_WINDOW_SECS: u64 = 10;
const DROP_APPROACH_RADIUS_M: i64 = 300;
const DEFAULT_ROAD_FACTOR_BPS: u32 = 13_500;

pub struct LiveTelemetrySession<'a> {
    pub hub: Option<&'a mut LiveHubController>,
    pub coalescer: &'a mut CoalescerState,
}

pub struct TelemetryService;

impl TelemetryService {
    pub async fn ingest_gps_ping(
        store: &dyn SqlStore,
        rate_limiter: &dyn RateLimiter,
        sink: &dyn EventSink,
        session: LiveTelemetrySession<'_>,
        ctx: &RequestContext,
        task_id: &DeliveryTaskId,
        input: TrackPingInput,
    ) -> Result<PingEvalResult, EngineError> {
        guard_write(ctx, &ctx.shop_id, "gps_ping", "create")?;
        input.coord.validate()?;

        let task = TasksRepository::find_task_by_id(store, &ctx.shop_id, task_id)
            .await?
            .ok_or_else(|| TrackingModuleError::NotFound {
                entity: "delivery_task",
                id: task_id.to_string(),
            })?;
        ensure_task_rider_owner(ctx, &task)?;
        if task.task_status.is_terminal() {
            return Err(EngineError::Conflict {
                message: "Cannot ingest GPS ping for a terminal delivery task".to_string(),
            });
        }
        let rider_id = task.assigned_rider_id.clone().ok_or_else(|| EngineError::Conflict {
            message: "Cannot ingest GPS ping before task assignment".to_string(),
        })?;

        let rate_key = LinearizableKey::GpsPingRateLimit {
            shop_id: ctx.shop_id.clone(),
            rider_id: rider_id.clone(),
        }
        .to_scoped_key()?;
        if !rate_limiter
            .check_and_consume_rate_limit(&rate_key, PING_MAX_PER_WINDOW, PING_WINDOW_SECS)
            .await?
        {
            return Ok(PingEvalResult {
                status: PingStatus::RateLimited,
                spoof_reason: None,
                dist_from_prev_m: 0,
                dt_secs: 0,
                computed_speed_cms: 0,
            });
        }

        let prev = Self::find_latest_accepted_ping(store, &ctx.shop_id, task_id).await?;
        let eval = evaluate_ping(&SpoofCheckConfig::default(), prev.as_ref(), &input);

        if eval.status == PingStatus::Spoofed {
            Self::insert_ping_row(store, ctx, &rider_id, task_id, &input, &eval).await?;
            return Ok(eval);
        }
        if eval.status == PingStatus::Stationary {
            return Ok(eval);
        }

        let prev_speed = prev.as_ref().map_or(input.speed_cms, |p| p.speed_cms);
        let eff_speed = smooth_speed_cms(prev_speed, eval.computed_speed_cms.max(input.speed_cms));
        let stops = TasksRepository::list_stops_for_task(store, &ctx.shop_id, task_id).await?;
        let rem_stops = u32::try_from(
            stops
                .iter()
                .filter(|s| matches!(s.stop_status, crate::models_fleet::StopStatus::Pending | crate::models_fleet::StopStatus::Arrived))
                .count(),
        )
        .unwrap_or(1);
        let eta = estimate_eta(
            input.coord,
            task.drop_coord,
            eff_speed,
            rem_stops.saturating_sub(1),
            DEFAULT_ROAD_FACTOR_BPS,
            input.recorded_at_ms,
            task.promised_arrival_ms,
        )?;

        let mut stmts = vec![Self::build_ping_stmt(ctx, &rider_id, task_id, &input, &eval)];
        if session.coalescer.should_flush(
            CoalescerConfig::default(),
            input.coord,
            input.recorded_at_ms,
            false,
        ) {
            stmts.push(build_coalesced_task_pos_stmt(
                &ctx.shop_id,
                task_id,
                input.coord,
                Some(eta.eta_secs),
                eta.sla_breached,
                input.recorded_at_ms,
            ));
            session.coalescer.record_flushed(input.coord, input.recorded_at_ms);
        }

        let ev = DomainEvent::RiderLocationUpdated {
            shop_id: ctx.shop_id.clone(),
            rider_id: rider_id.clone(),
            delivery_task_id: task_id.clone(),
            lat_e7: input.coord.lat_e7,
            lng_e7: input.coord.lng_e7,
            eta_secs: Some(eta.eta_secs),
            recorded_at_ms: input.recorded_at_ms,
        };
        commit_with_outbox(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::from_event(ev)?,
            input.recorded_at_ms,
        )
        .await?;

        if let Some(hub) = session.hub {
            let _ = hub.publish_ping(
                &CoalescedHubPing {
                    coord: input.coord,
                    speed_cms: eff_speed,
                    heading_deg: input.heading_deg,
                    eta_secs: eta.eta_secs,
                    recorded_at_ms: input.recorded_at_ms,
                    seq_no: u64::try_from(input.seq_no.max(1)).unwrap_or(1),
                },
                &rider_id,
                task_id,
                &task.fulfillment_id,
            )?;
        }

        Self::evaluate_geofences(store, sink, ctx, &task, &rider_id, input.coord, input.recorded_at_ms)
            .await?;

        Ok(eval)
    }

    async fn find_latest_accepted_ping(
        store: &dyn SqlStore,
        shop_id: &storeos_kernel::types::ShopId,
        task_id: &DeliveryTaskId,
    ) -> Result<Option<TrackPingInput>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT lat_e7, lng_e7, speed_cms, heading_deg, accuracy_m, battery_pct, is_mock_location, seq_no, recorded_at_ms
                 FROM rider_location_pings
                 WHERE shop_id = ? AND delivery_task_id = ? AND ping_status = 'ACCEPTED'
                 ORDER BY recorded_at_ms DESC, seq_no DESC LIMIT 1",
                vec![shop_id.into(), task_id.into()],
            )
            .await?;
        row.as_ref()
            .map(|r| {
                Ok(TrackPingInput {
                    coord: CoordE7::new(row_i64(r, "lat_e7")?, row_i64(r, "lng_e7")?)?,
                    speed_cms: row_i64(r, "speed_cms")?,
                    heading_deg: row_i64(r, "heading_deg")?,
                    accuracy_m: row_i64(r, "accuracy_m")?,
                    battery_pct: row_i64(r, "battery_pct")?,
                    is_mock_location: row_bool(r, "is_mock_location")?,
                    seq_no: row_i64(r, "seq_no")?,
                    recorded_at_ms: row_i64(r, "recorded_at_ms")?,
                })
            })
            .transpose()
    }

    fn build_ping_stmt(
        ctx: &RequestContext,
        rider_id: &RiderId,
        task_id: &DeliveryTaskId,
        input: &TrackPingInput,
        eval: &PingEvalResult,
    ) -> SqlStmt {
        let pid = GpsPingId::new();
        SqlStmt::new(
            "INSERT INTO rider_location_pings (id, shop_id, rider_id, delivery_task_id, lat_e7, lng_e7, speed_cms, heading_deg, accuracy_m, battery_pct, is_mock_location, ping_status, spoof_reason, dist_from_prev_m, dt_secs, seq_no, recorded_at_ms, created_at_ms)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            vec![
                (&pid).into(),
                (&ctx.shop_id).into(),
                rider_id.into(),
                task_id.into(),
                input.coord.lat_e7.into(),
                input.coord.lng_e7.into(),
                input.speed_cms.into(),
                input.heading_deg.into(),
                input.accuracy_m.into(),
                input.battery_pct.into(),
                if input.is_mock_location { 1_i64 } else { 0_i64 }.into(),
                eval.status.to_string().into(),
                eval.spoof_reason
                    .map(|r| r.to_string())
                    .map_or(SqlValue::Null, SqlValue::Text),
                eval.dist_from_prev_m.into(),
                eval.dt_secs.into(),
                input.seq_no.into(),
                input.recorded_at_ms.into(),
                input.recorded_at_ms.into(),
            ],
        )
    }

    async fn insert_ping_row(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        rider_id: &RiderId,
        task_id: &DeliveryTaskId,
        input: &TrackPingInput,
        eval: &PingEvalResult,
    ) -> Result<(), EngineError> {
        store
            .exec_batch_atomic(vec![Self::build_ping_stmt(ctx, rider_id, task_id, input, eval)])
            .await
            .map(|_| ())
    }

    async fn evaluate_geofences(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        task: &DeliveryTaskDto,
        rider_id: &RiderId,
        coord: CoordE7,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        // 1. Dark-store pickup zone check
        if let Some(ref loc_id) = task.stock_location_id
            && let Ok(geo) = get_location_geo(store, ctx, loc_id).await
            && let Some(center) = geo.coord
        {
            for zone in &geo.geofences {
                let inside = match (zone.radius_m, zone.polygon.is_empty()) {
                    (Some(r), _) if r > 0 => is_point_in_radius_m(coord, center, r),
                    (_, false) => is_point_in_polygon_i128(coord, &zone.polygon),
                    _ => false,
                };
                if inside {
                    Self::record_geofence_once(
                        store,
                        sink,
                        ctx,
                        &zone.id,
                        Some(loc_id),
                        rider_id,
                        &task.id,
                        GeofenceTriggerKind::EnterPickup,
                        coord,
                        now_ms,
                    )
                    .await?;
                }
            }
        }

        // 2. Drop zone approach (<= 300m) & entry (<= 120m)
        let drop_zone_id = GeofenceZoneId::from_ulid(task.id.as_ulid().clone());
        if is_point_in_radius_m(coord, task.drop_coord, DROP_APPROACH_RADIUS_M) {
            Self::record_geofence_once(
                store,
                sink,
                ctx,
                &drop_zone_id,
                task.stock_location_id.as_ref(),
                rider_id,
                &task.id,
                GeofenceTriggerKind::ApproachDrop,
                coord,
                now_ms,
            )
            .await?;
        }
        if is_point_in_radius_m(coord, task.drop_coord, 120) {
            Self::record_geofence_once(
                store,
                sink,
                ctx,
                &drop_zone_id,
                task.stock_location_id.as_ref(),
                rider_id,
                &task.id,
                GeofenceTriggerKind::EnterDrop,
                coord,
                now_ms,
            )
            .await?;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn record_geofence_once(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        zone_id: &GeofenceZoneId,
        stock_location_id: Option<&storeos_kernel::types::LocationId>,
        rider_id: &RiderId,
        task_id: &DeliveryTaskId,
        kind: GeofenceTriggerKind,
        coord: CoordE7,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        let kind_str = kind.to_string();
        let existing = store
            .query_one_opt(
                "SELECT id FROM geofence_events
                 WHERE shop_id = ? AND delivery_task_id = ? AND geofence_zone_id = ? AND trigger_kind = ? LIMIT 1",
                vec![
                    (&ctx.shop_id).into(),
                    task_id.into(),
                    zone_id.into(),
                    kind_str.clone().into(),
                ],
            )
            .await?;
        if existing.as_ref().and_then(|r| row_opt_str(r, "id")).is_some() {
            return Ok(());
        }
        let eid = UlidId::new().to_string();
        let stmt = SqlStmt::new(
            "INSERT INTO geofence_events (id, shop_id, geofence_zone_id, stock_location_id, rider_id, delivery_task_id, trigger_kind, lat_e7, lng_e7, triggered_at_ms, created_at_ms)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            vec![
                eid.into(),
                (&ctx.shop_id).into(),
                zone_id.into(),
                stock_location_id.map_or(SqlValue::Null, Into::into),
                rider_id.into(),
                task_id.into(),
                kind_str.clone().into(),
                coord.lat_e7.into(),
                coord.lng_e7.into(),
                now_ms.into(),
                now_ms.into(),
            ],
        );
        let ev = DomainEvent::GeofenceTriggered {
            shop_id: ctx.shop_id.clone(),
            zone_id: zone_id.clone(),
            rider_id: rider_id.clone(),
            delivery_task_id: task_id.clone(),
            trigger_kind: kind_str,
        };
        commit_with_outbox(store, sink, ctx, vec![stmt], OutboxMutation::from_event(ev)?, now_ms)
            .await?;
        Ok(())
    }
}
