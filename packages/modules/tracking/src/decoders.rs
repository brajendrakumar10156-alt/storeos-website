//! Fail-closed SQLite/D1 row decoders for riders, vehicles, and shifts (`storeos-tracking`).

use crate::models_fleet::{
    RiderDto, RiderShiftDto, RiderShiftStatus, RiderStatus, VehicleDto, VehicleType,
};
use serde_json::{Map, Value};
use std::str::FromStr;
use storeos_kernel::types::EngineError;
use storeos_mod_common::{
    row_bool, row_i64, row_opt_i64, row_opt_str, row_opt_typed_id, row_str, row_typed_id,
};

pub const RIDER_COLS: &str = "id, shop_id, user_id, seller_id, display_name, phone_masked, vehicle_id, status, shift_status, license_no, license_expiry_ms, rating_x100, version";
pub const VEHICLE_COLS: &str = "id, shop_id, registration_no, vehicle_type, max_payload_grams, max_volume_cm3, current_odometer_meters, is_active, version";
pub const SHIFT_COLS: &str = "id, shop_id, rider_id, vehicle_id, stock_location_id, shift_status, started_at_ms, ended_at_ms, version";

pub(crate) fn parse_enum<T: FromStr>(raw: &str, kind: &'static str) -> Result<T, EngineError> {
    raw.trim()
        .parse::<T>()
        .map_err(|_| EngineError::Permanent(format!("Invalid {kind} enum value '{raw}'")))
}

pub fn decode_rider_row(row: &Map<String, Value>) -> Result<RiderDto, EngineError> {
    Ok(RiderDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        user_id: row_typed_id(row, "user_id")?,
        seller_id: row_opt_typed_id(row, "seller_id")?,
        display_name: row_str(row, "display_name")?,
        phone_masked: row_str(row, "phone_masked")?,
        vehicle_id: row_opt_str(row, "vehicle_id"),
        status: parse_enum::<RiderStatus>(&row_str(row, "status")?, "RiderStatus")?,
        shift_status: parse_enum::<RiderShiftStatus>(
            &row_str(row, "shift_status")?,
            "RiderShiftStatus",
        )?,
        license_no: row_opt_str(row, "license_no"),
        license_expiry_ms: row_opt_i64(row, "license_expiry_ms"),
        rating_x100: row_i64(row, "rating_x100")?,
        version: row_i64(row, "version")?,
    })
}

pub fn decode_vehicle_row(row: &Map<String, Value>) -> Result<VehicleDto, EngineError> {
    Ok(VehicleDto {
        id: row_str(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        registration_no: row_str(row, "registration_no")?,
        vehicle_type: parse_enum::<VehicleType>(&row_str(row, "vehicle_type")?, "VehicleType")?,
        max_payload_grams: row_i64(row, "max_payload_grams")?,
        max_volume_cm3: row_i64(row, "max_volume_cm3")?,
        current_odometer_meters: row_i64(row, "current_odometer_meters")?,
        is_active: row_bool(row, "is_active")?,
        version: row_i64(row, "version")?,
    })
}

pub fn decode_shift_row(row: &Map<String, Value>) -> Result<RiderShiftDto, EngineError> {
    Ok(RiderShiftDto {
        id: row_str(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        rider_id: row_typed_id(row, "rider_id")?,
        vehicle_id: row_opt_str(row, "vehicle_id"),
        stock_location_id: row_typed_id(row, "stock_location_id")?,
        shift_status: row_str(row, "shift_status")?,
        started_at_ms: row_i64(row, "started_at_ms")?,
        ended_at_ms: row_opt_i64(row, "ended_at_ms"),
        version: row_i64(row, "version")?,
    })
}
