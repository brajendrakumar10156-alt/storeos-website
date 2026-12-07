//! Pure integer D1 write coalescer preventing 1 Hz telemetry lock storms (`storeos-tracking`).

use crate::geo_e7::{distance_meters_i128, CoordE7};
use storeos_kernel::db::{SqlStmt, SqlValue};
use storeos_kernel::types::{DeliveryTaskId, ShopId};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CoalescerConfig {
    pub flush_interval_ms: i64,
    pub min_displacement_m: i64,
}

impl Default for CoalescerConfig {
    fn default() -> Self {
        Self {
            flush_interval_ms: 20_000,
            min_displacement_m: 50,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CoalescerState {
    pub last_flushed_coord: Option<CoordE7>,
    pub last_flushed_at_ms: i64,
}

impl CoalescerState {
    pub fn should_flush(
        &self,
        cfg: CoalescerConfig,
        coord: CoordE7,
        now_ms: i64,
        force_terminal: bool,
    ) -> bool {
        if force_terminal {
            return true;
        }
        let Some(prev) = self.last_flushed_coord else {
            return true;
        };
        if now_ms.saturating_sub(self.last_flushed_at_ms) >= cfg.flush_interval_ms {
            return true;
        }
        distance_meters_i128(prev, coord) >= cfg.min_displacement_m
    }

    pub fn record_flushed(&mut self, coord: CoordE7, now_ms: i64) {
        self.last_flushed_coord = Some(coord);
        self.last_flushed_at_ms = now_ms;
    }
}

pub fn build_coalesced_task_pos_stmt(
    shop_id: &ShopId,
    task_id: &DeliveryTaskId,
    coord: CoordE7,
    eta_secs: Option<i64>,
    sla_breached: bool,
    now_ms: i64,
) -> SqlStmt {
    SqlStmt::new(
        "UPDATE delivery_tasks
         SET last_lat_e7 = ?, last_lng_e7 = ?, last_ping_at_ms = ?,
             eta_secs = COALESCE(?, eta_secs), sla_breached = ?,
             version = version + 1, updated_at_ms = ?
         WHERE shop_id = ? AND id = ? AND task_status NOT IN ('DELIVERED', 'RTO_INITIATED', 'CANCELED')",
        vec![
            coord.lat_e7.into(),
            coord.lng_e7.into(),
            now_ms.into(),
            eta_secs.map_or(SqlValue::Null, SqlValue::Int),
            if sla_breached { 1_i64 } else { 0_i64 }.into(),
            now_ms.into(),
            shop_id.into(),
            task_id.into(),
        ],
    )
}
