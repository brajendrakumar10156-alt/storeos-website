//! Fail-closed SQLite/D1 row decoders for `storeos-stock-location`.

use crate::models::{
    ClickAndCollectMode, LocationKind, StockLocationAddressDto, StockLocationDto,
    StockLocationServiceZoneDto,
};
use serde_json::{Map, Value};
use storeos_kernel::db::SqlValue;
use storeos_kernel::types::{EngineError, LocationId, ShopId, StockLocationZoneId};
use storeos_mod_common::{
    row_bool, row_i64, row_json_map, row_opt_i64, row_opt_str, row_opt_typed_id, row_str,
    row_typed_id,
};

pub const LOC_SELECT_COLS: &str = "sl.id, sl.shop_id, sl.name, sl.address_id, sl.location_kind, sl.click_and_collect, sl.is_private, sl.is_default, sl.priority_rank, sl.dispatch_cutoff_hour_ist, sl.origin_state_code, sl.gstin_branch, sl.metadata_json, sl.version, sl.created_at_ms, sl.updated_at_ms, sl.deleted_at_ms";
pub const ADDR_SELECT_COLS: &str = "id, shop_id, address_1, address_2, company, city, country_code, phone, postal_code, province, gst_state_code, metadata_json, version, created_at_ms, updated_at_ms, deleted_at_ms";
pub const ZONE_SELECT_COLS: &str = "id, shop_id, stock_location_id, country_code, postal_prefix, state_code, cod_allowed, zone_priority, estimated_min_days, estimated_max_days, is_active, created_at_ms, updated_at_ms";

pub fn opt_sql(v: Option<&str>) -> SqlValue {
    match v.map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) => s.into(),
        None => SqlValue::Null,
    }
}

pub fn decode_address_row(
    row: &Map<String, Value>,
) -> Result<StockLocationAddressDto, EngineError> {
    Ok(StockLocationAddressDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        address_1: row_str(row, "address_1")?,
        address_2: row_opt_str(row, "address_2"),
        company: row_opt_str(row, "company"),
        city: row_opt_str(row, "city"),
        country_code: row_str(row, "country_code")?,
        phone: row_opt_str(row, "phone"),
        postal_code: row_opt_str(row, "postal_code"),
        province: row_opt_str(row, "province"),
        gst_state_code: row_opt_str(row, "gst_state_code"),
        metadata: Value::Object(row_json_map(row, "metadata_json")?),
        version: row_i64(row, "version")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
        deleted_at_ms: row_opt_i64(row, "deleted_at_ms"),
    })
}

pub fn decode_location_row(row: &Map<String, Value>) -> Result<StockLocationDto, EngineError> {
    let location_kind = LocationKind::parse(&row_str(row, "location_kind")?)?;
    let click_and_collect = ClickAndCollectMode::parse(&row_str(row, "click_and_collect")?)?;
    let priority_rank =
        i32::try_from(row_i64(row, "priority_rank")?).map_err(|_| EngineError::MathOverflow)?;
    let dispatch_cutoff_hour_ist = u8::try_from(row_i64(row, "dispatch_cutoff_hour_ist")?)
        .map_err(|_| EngineError::MathOverflow)?;
    Ok(StockLocationDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        name: row_str(row, "name")?,
        address_id: row_opt_typed_id(row, "address_id")?,
        address: None,
        location_kind,
        click_and_collect,
        is_private: row_bool(row, "is_private")?,
        is_default: row_bool(row, "is_default")?,
        priority_rank,
        dispatch_cutoff_hour_ist,
        origin_state_code: row_opt_str(row, "origin_state_code"),
        gstin_branch: row_opt_str(row, "gstin_branch"),
        fulfillment_set_ids: Vec::new(),
        metadata: Value::Object(row_json_map(row, "metadata_json")?),
        version: row_i64(row, "version")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
        deleted_at_ms: row_opt_i64(row, "deleted_at_ms"),
    })
}

pub fn decode_service_zone_row(
    row: &Map<String, Value>,
) -> Result<StockLocationServiceZoneDto, EngineError> {
    let id: StockLocationZoneId = row_typed_id(row, "id")?;
    let shop_id: ShopId = row_typed_id(row, "shop_id")?;
    let stock_location_id: LocationId = row_typed_id(row, "stock_location_id")?;
    let zone_priority =
        i32::try_from(row_i64(row, "zone_priority")?).map_err(|_| EngineError::MathOverflow)?;
    let estimated_min_days =
        u16::try_from(row_i64(row, "estimated_min_days")?).map_err(|_| EngineError::MathOverflow)?;
    let estimated_max_days =
        u16::try_from(row_i64(row, "estimated_max_days")?).map_err(|_| EngineError::MathOverflow)?;
    Ok(StockLocationServiceZoneDto {
        id,
        shop_id,
        stock_location_id,
        country_code: row_str(row, "country_code")?,
        postal_prefix: row_str(row, "postal_prefix")?,
        state_code: row_opt_str(row, "state_code"),
        cod_allowed: row_bool(row, "cod_allowed")?,
        zone_priority,
        estimated_min_days,
        estimated_max_days,
        is_active: row_bool(row, "is_active")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}
