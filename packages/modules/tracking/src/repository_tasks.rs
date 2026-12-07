//! SQLite/D1 repository queries for delivery tasks, OTP verification & ordered stops (`storeos-tracking`).

use crate::decoders_tasks::{decode_stop_row, decode_task_row, STOP_COLS, TASK_COLS};
use crate::models_fleet::{DeliveryStopDto, DeliveryTaskDto};
use storeos_kernel::db::SqlStore;
use storeos_kernel::types::{DeliveryTaskId, EngineError, FulfillmentId, RiderId, ShopId};
use storeos_mod_common::{row_i64, row_opt_str};

pub struct TasksRepository;

impl TasksRepository {
    pub async fn find_task_by_id(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        task_id: &DeliveryTaskId,
    ) -> Result<Option<DeliveryTaskDto>, EngineError> {
        let sql = format!(
            "SELECT {TASK_COLS} FROM delivery_tasks WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL"
        );
        let row = store
            .query_one_opt(&sql, vec![shop_id.into(), task_id.into()])
            .await?;
        row.as_ref().map(decode_task_row).transpose()
    }

    pub async fn find_task_by_fulfillment(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        fulfillment_id: &FulfillmentId,
    ) -> Result<Option<DeliveryTaskDto>, EngineError> {
        let sql = format!(
            "SELECT {TASK_COLS} FROM delivery_tasks WHERE shop_id = ? AND fulfillment_id = ? AND deleted_at_ms IS NULL ORDER BY created_at_ms DESC LIMIT 1"
        );
        let row = store
            .query_one_opt(&sql, vec![shop_id.into(), fulfillment_id.into()])
            .await?;
        row.as_ref().map(decode_task_row).transpose()
    }

    pub async fn find_task_otp_digest(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        task_id: &DeliveryTaskId,
    ) -> Result<Option<String>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT otp_digest_hex FROM delivery_tasks WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL",
                vec![shop_id.into(), task_id.into()],
            )
            .await?;
        Ok(row.as_ref().and_then(|r| row_opt_str(r, "otp_digest_hex")))
    }

    pub async fn list_active_tasks_for_rider(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        rider_id: &RiderId,
    ) -> Result<Vec<DeliveryTaskDto>, EngineError> {
        let sql = format!(
            "SELECT {TASK_COLS} FROM delivery_tasks
             WHERE shop_id = ? AND assigned_rider_id = ? AND deleted_at_ms IS NULL
               AND task_status NOT IN ('DELIVERED', 'RTO_INITIATED', 'CANCELED')
             ORDER BY stop_sequence ASC, created_at_ms ASC"
        );
        let res = store
            .query_all(&sql, vec![shop_id.into(), rider_id.into()])
            .await?;
        res.rows.iter().map(decode_task_row).collect()
    }

    pub async fn sum_active_payload_grams_for_rider(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        rider_id: &RiderId,
    ) -> Result<i64, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT COALESCE(SUM(weight_grams), 0) AS total_grams
                 FROM delivery_tasks
                 WHERE shop_id = ? AND assigned_rider_id = ? AND deleted_at_ms IS NULL
                   AND task_status NOT IN ('DELIVERED', 'RTO_INITIATED', 'CANCELED')",
                vec![shop_id.into(), rider_id.into()],
            )
            .await?;
        match row {
            Some(ref r) => row_i64(r, "total_grams"),
            None => Ok(0),
        }
    }

    pub async fn count_active_tasks_for_rider(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        rider_id: &RiderId,
    ) -> Result<i64, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT COUNT(*) AS cnt FROM delivery_tasks
                 WHERE shop_id = ? AND assigned_rider_id = ? AND deleted_at_ms IS NULL
                   AND task_status NOT IN ('DELIVERED', 'RTO_INITIATED', 'CANCELED')",
                vec![shop_id.into(), rider_id.into()],
            )
            .await?;
        match row {
            Some(ref r) => row_i64(r, "cnt"),
            None => Ok(0),
        }
    }

    pub async fn list_stops_for_task(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        task_id: &DeliveryTaskId,
    ) -> Result<Vec<DeliveryStopDto>, EngineError> {
        let sql = format!(
            "SELECT {STOP_COLS} FROM delivery_task_stops WHERE shop_id = ? AND task_id = ? ORDER BY sequence_no ASC"
        );
        let res = store
            .query_all(&sql, vec![shop_id.into(), task_id.into()])
            .await?;
        res.rows.iter().map(decode_stop_row).collect()
    }

    pub async fn find_stop_by_id(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        task_id: &DeliveryTaskId,
        stop_id: &str,
    ) -> Result<Option<DeliveryStopDto>, EngineError> {
        let sql = format!(
            "SELECT {STOP_COLS} FROM delivery_task_stops WHERE shop_id = ? AND task_id = ? AND id = ?"
        );
        let row = store
            .query_one_opt(&sql, vec![shop_id.into(), task_id.into(), stop_id.trim().into()])
            .await?;
        row.as_ref().map(decode_stop_row).transpose()
    }
}
