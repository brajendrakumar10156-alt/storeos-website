//! Fail-closed D1 SQLite row decoders for v2 parcels, meta, scan anomalies, links & lane SLAs.

use crate::decoders_ops::decode_fulfillment_parcel_row;
use crate::models_tracking_v2::{
    CarrierLaneSlaDto, FulfillmentParcelStatus, FulfillmentParcelV2Dto, FulfillmentV2MetaDto,
    RvpDisputeStatus, ScanAnomalyDto, ScanAnomalyKind, ScanAnomalySeverity, ScanAnomalyStatus,
    TrackingLinkRecord,
};
use serde_json::{Map, Value};
use std::str::FromStr;
use storeos_kernel::types::EngineError;
use storeos_mod_common::{
    row_bool, row_i64, row_opt_i64, row_opt_str, row_opt_typed_id, row_paise, row_str,
    row_typed_id,
};

fn parse_v2_enum<T: FromStr>(raw: &str, code: &'static str) -> Result<T, EngineError> {
    raw.trim().parse::<T>().map_err(|_| EngineError::Validation {
        code,
        message: format!("Invalid stored enum value '{raw}'"),
    })
}

pub fn decode_fulfillment_parcel_v2_row(
    r: &Map<String, Value>,
) -> Result<FulfillmentParcelV2Dto, EngineError> {
    let parcel = decode_fulfillment_parcel_row(r)?;
    let status = parse_v2_enum::<FulfillmentParcelStatus>(
        &row_str(r, "parcel_status")?,
        "INVALID_PARCEL_STATUS",
    )?;
    Ok(FulfillmentParcelV2Dto {
        parcel,
        parcel_status: status,
        delivered_at_ms: row_opt_i64(r, "delivered_at_ms"),
        rto_delivered_at_ms: row_opt_i64(r, "rto_delivered_at_ms"),
        canceled_at_ms: row_opt_i64(r, "canceled_at_ms"),
    })
}

pub fn decode_fulfillment_v2_meta_row(
    r: &Map<String, Value>,
) -> Result<FulfillmentV2MetaDto, EngineError> {
    Ok(FulfillmentV2MetaDto {
        fulfillment_id: row_typed_id(r, "id")?,
        promised_edd_ms: row_opt_i64(r, "promised_edd_ms"),
        sla_breached: row_bool(r, "sla_breached")?,
        sla_breach_reason: row_opt_str(r, "sla_breach_reason"),
        billed_weight_grams: row_opt_i64(r, "billed_weight_grams"),
        weight_discrepancy_grams: row_i64(r, "weight_discrepancy_grams")?,
        rto_awb_number: row_opt_str(r, "rto_awb_number"),
        rto_reason_code: row_opt_str(r, "rto_reason_code"),
        rvp_dispute_status: parse_v2_enum::<RvpDisputeStatus>(
            &row_str(r, "rvp_dispute_status")?,
            "INVALID_RVP_DISPUTE_STATUS",
        )?,
        rvp_dispute_reason: row_opt_str(r, "rvp_dispute_reason"),
        max_ndr_attempts: row_i64(r, "max_ndr_attempts")?,
        seller_payout_minor: row_paise(r, "seller_payout_minor")?,
    })
}

pub fn decode_scan_anomaly_row(r: &Map<String, Value>) -> Result<ScanAnomalyDto, EngineError> {
    Ok(ScanAnomalyDto {
        id: row_str(r, "id")?,
        shop_id: row_typed_id(r, "shop_id")?,
        fulfillment_id: row_typed_id(r, "fulfillment_id")?,
        tracking_event_id: row_opt_str(r, "tracking_event_id"),
        anomaly_kind: parse_v2_enum::<ScanAnomalyKind>(
            &row_str(r, "anomaly_kind")?,
            "INVALID_ANOMALY_KIND",
        )?,
        severity: parse_v2_enum::<ScanAnomalySeverity>(
            &row_str(r, "severity")?,
            "INVALID_ANOMALY_SEVERITY",
        )?,
        status: parse_v2_enum::<ScanAnomalyStatus>(
            &row_str(r, "status")?,
            "INVALID_ANOMALY_STATUS",
        )?,
        details_json: row_str(r, "details_json")?,
        billed_weight_grams: row_opt_i64(r, "billed_weight_grams"),
        chargeable_grams: row_opt_i64(r, "chargeable_grams"),
        resolved_by: row_opt_str(r, "resolved_by"),
        resolved_at_ms: row_opt_i64(r, "resolved_at_ms"),
        version: row_i64(r, "version")?,
        created_at_ms: row_i64(r, "created_at_ms")?,
    })
}

pub fn decode_tracking_link_row(
    r: &Map<String, Value>,
) -> Result<TrackingLinkRecord, EngineError> {
    Ok(TrackingLinkRecord {
        id: row_typed_id(r, "id")?,
        shop_id: row_typed_id(r, "shop_id")?,
        order_id: row_typed_id(r, "order_id")?,
        order_group_id: row_opt_str(r, "order_group_id"),
        fulfillment_id: row_opt_typed_id(r, "fulfillment_id")?,
        token_hmac: row_str(r, "token_hmac")?,
        token_prefix: row_str(r, "token_prefix")?,
        expires_at_ms: row_i64(r, "expires_at_ms")?,
        revoked_at_ms: row_opt_i64(r, "revoked_at_ms"),
        view_count: row_i64(r, "view_count")?,
        version: row_i64(r, "version")?,
    })
}

pub fn decode_carrier_lane_sla_row(
    r: &Map<String, Value>,
) -> Result<CarrierLaneSlaDto, EngineError> {
    let min_days =
        u16::try_from(row_i64(r, "min_days")?).map_err(|_| EngineError::MathOverflow)?;
    let max_days =
        u16::try_from(row_i64(r, "max_days")?).map_err(|_| EngineError::MathOverflow)?;
    let cutoff_hour_ist =
        u8::try_from(row_i64(r, "cutoff_hour_ist")?).map_err(|_| EngineError::MathOverflow)?;
    Ok(CarrierLaneSlaDto {
        id: row_str(r, "id")?,
        shop_id: row_typed_id(r, "shop_id")?,
        provider_id: row_str(r, "provider_id")?,
        origin_pin_prefix: row_str(r, "origin_pin_prefix")?,
        dest_pin_prefix: row_str(r, "dest_pin_prefix")?,
        mode: row_str(r, "mode")?,
        min_days,
        max_days,
        cutoff_hour_ist,
        is_active: row_bool(r, "is_active")?,
    })
}
