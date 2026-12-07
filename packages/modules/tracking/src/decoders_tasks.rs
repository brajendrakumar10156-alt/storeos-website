//! Fail-closed SQLite/D1 row decoders for delivery tasks and ordered stops (`storeos-tracking`).

use crate::decoders::parse_enum;
use crate::geo_e7::CoordE7;
use crate::models_fleet::{
    CodSettlementMode, DeliveryStopDto, DeliveryTaskDto, DeliveryTaskKind, DeliveryTaskStatus,
    StopKind, StopStatus,
};
use serde_json::{Map, Value};
use storeos_kernel::types::EngineError;
use storeos_mod_common::{
    row_bool, row_i64, row_opt_i64, row_opt_str, row_opt_typed_id, row_paise, row_str,
    row_typed_id,
};

pub const TASK_COLS: &str = "id, shop_id, seller_id, fulfillment_id, order_id, order_group_id, stock_location_id, task_kind, task_status, pickup_lat_e7, pickup_lng_e7, drop_lat_e7, drop_lng_e7, drop_pin, assigned_rider_id, assigned_vehicle_id, stop_sequence, stop_locked, eta_secs, promised_arrival_ms, sla_breached, weight_grams, collectable_cod_minor, cod_collected_minor, cod_settlement_mode, otp_required, otp_verified, last_lat_e7, last_lng_e7, last_ping_at_ms, version";
pub const STOP_COLS: &str = "id, shop_id, task_id, rider_id, sequence_no, stop_kind, stop_status, lat_e7, lng_e7, radius_m, address_summary, locked, skipped_reason, version";

pub fn decode_task_row(row: &Map<String, Value>) -> Result<DeliveryTaskDto, EngineError> {
    let pickup_coord = CoordE7::new(row_i64(row, "pickup_lat_e7")?, row_i64(row, "pickup_lng_e7")?)?;
    let drop_coord = CoordE7::new(row_i64(row, "drop_lat_e7")?, row_i64(row, "drop_lng_e7")?)?;

    Ok(DeliveryTaskDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        seller_id: row_opt_typed_id(row, "seller_id")?,
        fulfillment_id: row_typed_id(row, "fulfillment_id")?,
        order_id: row_opt_typed_id(row, "order_id")?,
        order_group_id: row_opt_str(row, "order_group_id"),
        stock_location_id: row_opt_typed_id(row, "stock_location_id")?,
        task_kind: parse_enum::<DeliveryTaskKind>(&row_str(row, "task_kind")?, "DeliveryTaskKind")?,
        task_status: parse_enum::<DeliveryTaskStatus>(
            &row_str(row, "task_status")?,
            "DeliveryTaskStatus",
        )?,
        pickup_coord,
        drop_coord,
        drop_pin: row_opt_str(row, "drop_pin"),
        assigned_rider_id: row_opt_typed_id(row, "assigned_rider_id")?,
        assigned_vehicle_id: row_opt_str(row, "assigned_vehicle_id"),
        stop_sequence: row_i64(row, "stop_sequence")?,
        stop_locked: row_bool(row, "stop_locked")?,
        eta_secs: row_opt_i64(row, "eta_secs"),
        promised_arrival_ms: row_opt_i64(row, "promised_arrival_ms"),
        sla_breached: row_bool(row, "sla_breached")?,
        weight_grams: row_i64(row, "weight_grams")?,
        collectable_cod_minor: row_paise(row, "collectable_cod_minor")?,
        cod_collected_minor: row_paise(row, "cod_collected_minor")?,
        cod_settlement_mode: parse_enum::<CodSettlementMode>(
            &row_str(row, "cod_settlement_mode")?,
            "CodSettlementMode",
        )?,
        otp_required: row_bool(row, "otp_required")?,
        otp_verified: row_bool(row, "otp_verified")?,
        last_lat_e7: row_opt_i64(row, "last_lat_e7"),
        last_lng_e7: row_opt_i64(row, "last_lng_e7"),
        last_ping_at_ms: row_opt_i64(row, "last_ping_at_ms"),
        version: row_i64(row, "version")?,
    })
}

pub fn decode_stop_row(row: &Map<String, Value>) -> Result<DeliveryStopDto, EngineError> {
    let coord = CoordE7::new(row_i64(row, "lat_e7")?, row_i64(row, "lng_e7")?)?;
    Ok(DeliveryStopDto {
        id: row_str(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        task_id: row_typed_id(row, "task_id")?,
        rider_id: row_opt_typed_id(row, "rider_id")?,
        sequence_no: row_i64(row, "sequence_no")?,
        stop_kind: parse_enum::<StopKind>(&row_str(row, "stop_kind")?, "StopKind")?,
        stop_status: parse_enum::<StopStatus>(&row_str(row, "stop_status")?, "StopStatus")?,
        coord,
        radius_m: row_i64(row, "radius_m")?,
        address_summary: row_str(row, "address_summary")?,
        locked: row_bool(row, "locked")?,
        skipped_reason: row_opt_str(row, "skipped_reason"),
        version: row_i64(row, "version")?,
    })
}
