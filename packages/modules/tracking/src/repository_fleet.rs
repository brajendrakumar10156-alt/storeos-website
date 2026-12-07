//! SQLite/D1 repository queries for fleet riders, vehicles & shifts (`storeos-tracking`).

use crate::decoders::{
    decode_rider_row, decode_shift_row, decode_vehicle_row, RIDER_COLS, SHIFT_COLS, VEHICLE_COLS,
};
use crate::models_fleet::{RiderDto, RiderShiftDto, VehicleDto};
use storeos_kernel::db::SqlStore;
use storeos_kernel::types::{EngineError, RiderId, ShopId, UserId};
use storeos_mod_common::row_opt_str;

pub struct FleetRepository;

impl FleetRepository {
    pub async fn find_rider_by_id(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        rider_id: &RiderId,
    ) -> Result<Option<RiderDto>, EngineError> {
        let sql = format!(
            "SELECT {RIDER_COLS} FROM riders WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL"
        );
        let row = store
            .query_one_opt(&sql, vec![shop_id.into(), rider_id.into()])
            .await?;
        row.as_ref().map(decode_rider_row).transpose()
    }

    pub async fn find_rider_by_user(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        user_id: &UserId,
    ) -> Result<Option<RiderDto>, EngineError> {
        let sql = format!(
            "SELECT {RIDER_COLS} FROM riders WHERE shop_id = ? AND user_id = ? AND deleted_at_ms IS NULL"
        );
        let row = store
            .query_one_opt(&sql, vec![shop_id.into(), user_id.into()])
            .await?;
        row.as_ref().map(decode_rider_row).transpose()
    }

    pub async fn find_rider_phone_sealed(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        rider_id: &RiderId,
    ) -> Result<Option<String>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT phone_sealed FROM riders WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL",
                vec![shop_id.into(), rider_id.into()],
            )
            .await?;
        Ok(row.as_ref().and_then(|r| row_opt_str(r, "phone_sealed")))
    }

    pub async fn list_riders(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<RiderDto>, EngineError> {
        let sql = format!(
            "SELECT {RIDER_COLS} FROM riders WHERE shop_id = ? AND deleted_at_ms IS NULL
             ORDER BY created_at_ms DESC LIMIT ? OFFSET ?"
        );
        let res = store
            .query_all(
                &sql,
                vec![shop_id.into(), limit.clamp(1, 200).into(), offset.max(0).into()],
            )
            .await?;
        res.rows.iter().map(decode_rider_row).collect()
    }

    pub async fn find_vehicle_by_id(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        vehicle_id: &str,
    ) -> Result<Option<VehicleDto>, EngineError> {
        let sql = format!(
            "SELECT {VEHICLE_COLS} FROM rider_vehicles WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL"
        );
        let row = store
            .query_one_opt(&sql, vec![shop_id.into(), vehicle_id.trim().into()])
            .await?;
        row.as_ref().map(decode_vehicle_row).transpose()
    }

    pub async fn find_active_shift_for_rider(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        rider_id: &RiderId,
    ) -> Result<Option<RiderShiftDto>, EngineError> {
        let sql = format!(
            "SELECT {SHIFT_COLS} FROM rider_shifts
             WHERE shop_id = ? AND rider_id = ? AND shift_status = 'ACTIVE'
             ORDER BY started_at_ms DESC LIMIT 1"
        );
        let row = store
            .query_one_opt(&sql, vec![shop_id.into(), rider_id.into()])
            .await?;
        row.as_ref().map(decode_shift_row).transpose()
    }

    pub async fn find_shift_by_id(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        shift_id: &str,
    ) -> Result<Option<RiderShiftDto>, EngineError> {
        let sql = format!("SELECT {SHIFT_COLS} FROM rider_shifts WHERE shop_id = ? AND id = ?");
        let row = store
            .query_one_opt(&sql, vec![shop_id.into(), shift_id.trim().into()])
            .await?;
        row.as_ref().map(decode_shift_row).transpose()
    }
}
