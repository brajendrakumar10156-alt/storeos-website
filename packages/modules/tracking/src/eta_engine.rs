//! Pure-integer dynamic ETA & SLA promise comparator (`storeos-tracking`). Zero floats.

use crate::geo_e7::{distance_meters_i128, CoordE7};
use crate::models_telemetry::EtaEstimate;
use storeos_kernel::types::EngineError;

const MIN_URBAN_SPEED_CMS: i64 = 350;  // 12.6 km/h floor
const MAX_URBAN_SPEED_CMS: i64 = 1_400; // 50.4 km/h cap
const DEFAULT_STOP_DWELL_SECS: i64 = 180; // 3 mins per intermediate drop

/// Computes live ETA in integer seconds from aerial distance, road tortuosity factor (`bps`),
/// clamped urban speed (`cm/s`), and intermediate handover stops.
pub fn estimate_eta(
    current: CoordE7,
    destination: CoordE7,
    speed_cms: i64,
    stop_count_remaining: u32,
    road_factor_bps: u32,
    now_ms: i64,
    promised_arrival_ms: Option<i64>,
) -> Result<EtaEstimate, EngineError> {
    current.validate()?;
    destination.validate()?;
    let factor = road_factor_bps.clamp(10_000, 30_000);
    let rem_m = distance_meters_i128(current, destination);
    let adj_m = i128::from(rem_m)
        .saturating_mul(i128::from(factor))
        / 10_000;
    let adj_m_i64 = i64::try_from(adj_m).unwrap_or(i64::MAX);

    let eff_speed = speed_cms.clamp(MIN_URBAN_SPEED_CMS, MAX_URBAN_SPEED_CMS);
    let travel_secs = (adj_m.saturating_mul(100) + i128::from(eff_speed) - 1)
        / i128::from(eff_speed);
    let dwell_secs = i128::from(stop_count_remaining).saturating_mul(i128::from(DEFAULT_STOP_DWELL_SECS));
    let eta_secs = i64::try_from(travel_secs.saturating_add(dwell_secs)).unwrap_or(i64::MAX);
    let eta_ms = eta_secs.saturating_mul(1_000);
    let est_arrival_ms = now_ms.saturating_add(eta_ms);
    let sla_breached = promised_arrival_ms.is_some_and(|p| est_arrival_ms > p);

    Ok(EtaEstimate {
        remaining_distance_m: rem_m,
        adjusted_road_distance_m: adj_m_i64,
        eta_secs,
        estimated_arrival_ms: est_arrival_ms,
        sla_breached,
    })
}
