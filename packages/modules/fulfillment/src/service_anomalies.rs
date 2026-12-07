//! Carrier lane SLA / promised EDD, StalledInHub detection, standalone scan anomalies & seller isolation (`storeos-fulfillment`).

use crate::errors::{ensure_occ_updated, occ_abort_fulfillment_stmt};
use crate::models::FulfillmentStatus;
use crate::models_tracking_v2::{
    CarrierLaneSlaDto, CarrierLaneSlaInput, RecordScanAnomalyInput, ScanAnomalyDto,
    ScanAnomalyKind, ScanAnomalyStatus,
};
use crate::repository_ops::FulfillmentOpsRepository;
use crate::repository_tracking_v2::FulfillmentTrackingV2Repository;
use crate::validators::validate_provider_id;
use serde_json::{json, Value};
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::{DomainEvent, EventSink};
use storeos_kernel::types::{
    EngineError, FulfillmentId, RequestContext, SellerId, UlidId,
};
use storeos_mod_common::{commit_with_outbox, guard_write, require_non_empty, OutboxMutation};
use storeos_stock_location::sla_calendar::{compute_promised_edd_window, LocationHolidayRule};

const STALLED_HUB_THRESHOLD_MS: i64 = 172_800_000; // 48 hours

pub struct FulfillmentAnomalyService;

impl FulfillmentAnomalyService {
    /// Fail-closed multi-seller guard: rejects cross-seller resource access as `NotFound`.
    pub fn enforce_seller_scope(
        entity: &'static str,
        id: &str,
        owner_seller: Option<&SellerId>,
        caller_seller: Option<&SellerId>,
    ) -> Result<(), EngineError> {
        if let Some(caller) = caller_seller
            && owner_seller != Some(caller)
        {
            return Err(EngineError::NotFound {
                entity: entity.to_string(),
                id: id.to_string(),
            });
        }
        Ok(())
    }

    pub async fn upsert_carrier_lane_sla(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        input: CarrierLaneSlaInput,
        now_ms: i64,
    ) -> Result<CarrierLaneSlaDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "carrier_config", "update")?;
        let prov = validate_provider_id(&input.provider_id)?;
        let orig = validate_pin_prefix(&input.origin_pin_prefix)?;
        let dest = validate_pin_prefix(&input.dest_pin_prefix)?;
        let mode = require_non_empty(&input.mode, "INVALID_SLA_MODE", "Mode", 24)?
            .to_ascii_uppercase();
        if input.min_days > input.max_days || input.max_days > 90 || input.cutoff_hour_ist > 23 {
            return Err(EngineError::Validation {
                code: "INVALID_CARRIER_LANE_SLA",
                message: "Carrier lane SLA must satisfy min_days <= max_days <= 90 and cutoff_hour_ist <= 23".to_string(),
            });
        }
        let id = UlidId::new().as_str().to_string();
        store
            .exec_batch_atomic(vec![SqlStmt::new(
                "INSERT INTO carrier_lane_slas (id, shop_id, provider_id, origin_pin_prefix, dest_pin_prefix, mode, min_days, max_days, cutoff_hour_ist, is_active, created_at_ms, updated_at_ms)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?, ?)
                 ON CONFLICT(shop_id, provider_id, origin_pin_prefix, dest_pin_prefix, mode)
                 DO UPDATE SET min_days = excluded.min_days, max_days = excluded.max_days, cutoff_hour_ist = excluded.cutoff_hour_ist, is_active = 1, updated_at_ms = excluded.updated_at_ms",
                vec![
                    id.clone().into(),
                    (&ctx.shop_id).into(),
                    prov.clone().into(),
                    orig.clone().into(),
                    dest.clone().into(),
                    mode.clone().into(),
                    i64::from(input.min_days).into(),
                    i64::from(input.max_days).into(),
                    i64::from(input.cutoff_hour_ist).into(),
                    now_ms.into(),
                    now_ms.into(),
                ],
            )])
            .await?;
        Ok(CarrierLaneSlaDto {
            id,
            shop_id: ctx.shop_id.clone(),
            provider_id: prov,
            origin_pin_prefix: orig,
            dest_pin_prefix: dest,
            mode,
            min_days: input.min_days,
            max_days: input.max_days,
            cutoff_hour_ist: input.cutoff_hour_ist,
            is_active: true,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn compute_fulfillment_promised_edd(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        fulfillment_id: &FulfillmentId,
        origin_pincode: &str,
        dest_pincode: &str,
        provider_id: &str,
        mode: &str,
        placed_ms: i64,
        holidays: &[LocationHolidayRule],
        weekly_off_mask: u8,
        now_ms: i64,
    ) -> Result<i64, EngineError> {
        Self::compute_fulfillment_promised_edd_for_seller(
            store,
            ctx,
            None,
            fulfillment_id,
            origin_pincode,
            dest_pincode,
            provider_id,
            mode,
            placed_ms,
            holidays,
            weekly_off_mask,
            now_ms,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn compute_fulfillment_promised_edd_for_seller(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        caller_seller_id: Option<&SellerId>,
        fulfillment_id: &FulfillmentId,
        origin_pincode: &str,
        dest_pincode: &str,
        provider_id: &str,
        mode: &str,
        placed_ms: i64,
        holidays: &[LocationHolidayRule],
        weekly_off_mask: u8,
        now_ms: i64,
    ) -> Result<i64, EngineError> {
        guard_write(ctx, &ctx.shop_id, "fulfillment", "update")?;
        let ful = FulfillmentOpsRepository::find_fulfillment(store, &ctx.shop_id, fulfillment_id)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "fulfillment".into(),
                id: fulfillment_id.to_string(),
            })?;
        Self::enforce_seller_scope(
            "fulfillment",
            ful.id.as_str(),
            ful.seller_id.as_ref(),
            caller_seller_id,
        )?;
        let prov = validate_provider_id(provider_id)?;
        let clean_mode = require_non_empty(mode, "INVALID_SLA_MODE", "Mode", 24)?.to_ascii_uppercase();
        let lane = FulfillmentTrackingV2Repository::find_matching_lane_sla(
            store, &ctx.shop_id, &prov, origin_pincode, dest_pincode, &clean_mode,
        )
        .await?;
        let (min_d, max_d, cutoff) = lane
            .map(|l| (l.min_days, l.max_days, l.cutoff_hour_ist))
            .unwrap_or((2, 5, 16));
        let win = compute_promised_edd_window(
            placed_ms, cutoff, holidays, weekly_off_mask, min_d, max_d,
        )?;
        let res = store
            .exec_batch_atomic(vec![SqlStmt::new(
                "UPDATE fulfillments SET promised_edd_ms = ?, version = version + 1, updated_at_ms = ?
                 WHERE shop_id = ? AND id = ? AND version = ?",
                vec![
                    win.promised_max_ms.into(),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    (&ful.id).into(),
                    ful.version.into(),
                ],
            )])
            .await?;
        ensure_occ_updated(res.first().map_or(0, |r| r.rows_affected), "fulfillment", ful.id.as_str())?;
        Ok(win.promised_max_ms)
    }

    pub async fn check_sla_breach_and_stalled(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        fulfillment_id: &FulfillmentId,
        now_ms: i64,
    ) -> Result<bool, EngineError> {
        guard_write(ctx, &ctx.shop_id, "fulfillment", "update")?;
        let ful = FulfillmentOpsRepository::find_fulfillment(store, &ctx.shop_id, fulfillment_id)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "fulfillment".into(),
                id: fulfillment_id.to_string(),
            })?;
        if matches!(
            ful.status,
            FulfillmentStatus::Delivered | FulfillmentStatus::RtoDelivered | FulfillmentStatus::Canceled
        ) {
            return Ok(false);
        }
        let meta = FulfillmentTrackingV2Repository::find_fulfillment_v2_meta(
            store, &ctx.shop_id, &ful.id,
        )
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "fulfillment".into(),
            id: ful.id.to_string(),
        })?;
        if meta.sla_breached {
            return Ok(false);
        }

        let events = FulfillmentOpsRepository::list_tracking_events(store, &ctx.shop_id, &ful.id).await?;
        let last_activity = events
            .last()
            .map(|e| e.event_time_ms)
            .or(ful.shipped_at_ms);

        let reason = if meta.promised_edd_ms.is_some_and(|edd| now_ms > edd) {
            Some("Promised EDD breached".to_string())
        } else if last_activity.is_some_and(|ts| now_ms.saturating_sub(ts) >= STALLED_HUB_THRESHOLD_MS) {
            Some("Shipment stalled in transit hub >= 48h".to_string())
        } else {
            None
        };
        let Some(breach_reason) = reason else {
            return Ok(false);
        };

        let anom_id = UlidId::new().as_str().to_string();
        let details = json!({ "reason": breach_reason }).to_string();
        let stmts = vec![
            SqlStmt::new(
                "UPDATE fulfillments SET sla_breached = 1, sla_breach_reason = ?, version = version + 1, updated_at_ms = ?
                 WHERE shop_id = ? AND id = ? AND version = ?",
                vec![
                    breach_reason.into(),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    (&ful.id).into(),
                    ful.version.into(),
                ],
            ),
            occ_abort_fulfillment_stmt(),
            SqlStmt::new(
                "INSERT INTO scan_anomalies (id, shop_id, fulfillment_id, tracking_event_id, anomaly_kind, severity, status, details_json, version, created_at_ms, updated_at_ms)
                 VALUES (?, ?, ?, NULL, ?, 'WARNING', 'OPEN', ?, 1, ?, ?)",
                vec![
                    anom_id.into(),
                    (&ctx.shop_id).into(),
                    (&ful.id).into(),
                    ScanAnomalyKind::StalledInHub.as_str().into(),
                    details.into(),
                    now_ms.into(),
                    now_ms.into(),
                ],
            ),
        ];
        let ev = DomainEvent::ScanAnomalyDetected {
            shop_id: ctx.shop_id.clone(),
            fulfillment_id: ful.id.clone(),
            anomaly_kind: ScanAnomalyKind::StalledInHub.as_str().to_string(),
            billed_weight_grams: None,
            chargeable_grams: None,
        };
        let res = commit_with_outbox(store, sink, ctx, stmts, OutboxMutation::from_event(ev)?, now_ms)
            .await?;
        ensure_occ_updated(res.first().map_or(0, |r| r.rows_affected), "fulfillment", ful.id.as_str())?;
        Ok(true)
    }

    pub async fn record_scan_anomaly(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: RecordScanAnomalyInput,
        now_ms: i64,
    ) -> Result<ScanAnomalyDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "scan_anomaly", "create")?;
        let ful = FulfillmentOpsRepository::find_fulfillment(
            store,
            &ctx.shop_id,
            &input.fulfillment_id,
        )
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "fulfillment".into(),
            id: input.fulfillment_id.to_string(),
        })?;
        Self::enforce_seller_scope(
            "fulfillment",
            ful.id.as_str(),
            ful.seller_id.as_ref(),
            input.caller_seller_id.as_ref(),
        )?;
        let parsed: Value = serde_json::from_str(&input.details_json).map_err(|_| {
            EngineError::Validation {
                code: "INVALID_ANOMALY_DETAILS",
                message: "details_json must be valid JSON object".to_string(),
            }
        })?;
        if !parsed.is_object() {
            return Err(EngineError::Validation {
                code: "INVALID_ANOMALY_DETAILS",
                message: "details_json must be a JSON object".to_string(),
            });
        }
        if input.billed_weight_grams.is_some_and(|w| w < 0)
            || input.chargeable_grams.is_some_and(|w| w < 0)
        {
            return Err(EngineError::Validation {
                code: "INVALID_WEIGHT_GRAMS",
                message: "Weight grams must be non-negative".to_string(),
            });
        }
        let aid = UlidId::new().as_str().to_string();
        let clean_details = parsed.to_string();
        let stmts = vec![SqlStmt::new(
            "INSERT INTO scan_anomalies (id, shop_id, fulfillment_id, tracking_event_id, anomaly_kind, severity, status, details_json, billed_weight_grams, chargeable_grams, version, created_at_ms, updated_at_ms)
             VALUES (?, ?, ?, ?, ?, ?, 'OPEN', ?, ?, ?, 1, ?, ?)",
            vec![
                aid.clone().into(),
                (&ctx.shop_id).into(),
                (&ful.id).into(),
                input.tracking_event_id.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                input.anomaly_kind.as_str().into(),
                input.severity.to_string().into(),
                clean_details.clone().into(),
                input.billed_weight_grams.map(Into::into).unwrap_or(SqlValue::Null),
                input.chargeable_grams.map(Into::into).unwrap_or(SqlValue::Null),
                now_ms.into(),
                now_ms.into(),
            ],
        )];
        let ev = DomainEvent::ScanAnomalyDetected {
            shop_id: ctx.shop_id.clone(),
            fulfillment_id: ful.id.clone(),
            anomaly_kind: input.anomaly_kind.as_str().to_string(),
            billed_weight_grams: input.billed_weight_grams,
            chargeable_grams: input.chargeable_grams,
        };
        commit_with_outbox(store, sink, ctx, stmts, OutboxMutation::from_event(ev)?, now_ms).await?;

        Ok(ScanAnomalyDto {
            id: aid,
            shop_id: ctx.shop_id.clone(),
            fulfillment_id: ful.id,
            tracking_event_id: input.tracking_event_id,
            anomaly_kind: input.anomaly_kind,
            severity: input.severity,
            status: ScanAnomalyStatus::Open,
            details_json: clean_details,
            billed_weight_grams: input.billed_weight_grams,
            chargeable_grams: input.chargeable_grams,
            resolved_by: None,
            resolved_at_ms: None,
            version: 1,
            created_at_ms: now_ms,
        })
    }
}

fn validate_pin_prefix(raw: &str) -> Result<String, EngineError> {
    let clean = raw.trim();
    if clean == "*" {
        return Ok("*".to_string());
    }
    if !(1..=6).contains(&clean.len()) || !clean.bytes().all(|b| b.is_ascii_digit()) {
        return Err(EngineError::Validation {
            code: "INVALID_PIN_PREFIX",
            message: "PIN prefix must be '*' or 1..=6 ASCII digits".to_string(),
        });
    }
    Ok(clean.to_string())
}
