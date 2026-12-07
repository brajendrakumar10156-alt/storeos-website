//! Pure integer GPS anti-spoofing, accuracy filter, teleport guard & stationary jitter
//! filter (`storeos-tracking`). Zero floating-point arithmetic.

use crate::geo_e7::distance_meters_i128;
use crate::models_telemetry::{PingEvalResult, PingStatus, SpoofReason, TrackPingInput};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpoofCheckConfig {
    pub max_speed_cms: i64,        // 3_600 cm/s (~130 km/h)
    pub teleport_dist_m: i64,      // 5_000 m jump inside short dt
    pub teleport_max_dt_secs: i64, // 10 s window
    pub max_accuracy_m: i64,       // 100 m max acceptable GPS circle
    pub stationary_jitter_m: i64,  // < 8 m drift counts as stationary jitter
}

impl Default for SpoofCheckConfig {
    fn default() -> Self {
        Self {
            max_speed_cms: 3_600,
            teleport_dist_m: 5_000,
            teleport_max_dt_secs: 10,
            max_accuracy_m: 100,
            stationary_jitter_m: 8,
        }
    }
}

/// Evaluates incoming rider GPS ping against mock flags, accuracy threshold & kinematics.
pub fn evaluate_ping(
    cfg: &SpoofCheckConfig,
    prev: Option<&TrackPingInput>,
    curr: &TrackPingInput,
) -> PingEvalResult {
    if curr.is_mock_location {
        return PingEvalResult {
            status: PingStatus::Spoofed,
            spoof_reason: Some(SpoofReason::MockLocationFlag),
            dist_from_prev_m: 0,
            dt_secs: 0,
            computed_speed_cms: 0,
        };
    }
    if curr.accuracy_m < 0 || curr.accuracy_m > cfg.max_accuracy_m {
        return PingEvalResult {
            status: PingStatus::Spoofed,
            spoof_reason: Some(SpoofReason::LowAccuracy),
            dist_from_prev_m: 0,
            dt_secs: 0,
            computed_speed_cms: 0,
        };
    }
    let Some(p) = prev else {
        return PingEvalResult {
            status: PingStatus::Accepted,
            spoof_reason: None,
            dist_from_prev_m: 0,
            dt_secs: 0,
            computed_speed_cms: curr.speed_cms.max(0),
        };
    };

    if curr.recorded_at_ms <= p.recorded_at_ms {
        return PingEvalResult {
            status: PingStatus::Spoofed,
            spoof_reason: Some(SpoofReason::StaleTimestamp),
            dist_from_prev_m: 0,
            dt_secs: 0,
            computed_speed_cms: 0,
        };
    }

    let dt_ms = curr.recorded_at_ms.saturating_sub(p.recorded_at_ms);
    let dt_secs = (dt_ms / 1_000).max(1);
    let dist_m = distance_meters_i128(p.coord, curr.coord);
    let computed_speed_cms = i128::from(dist_m)
        .saturating_mul(100)
        .checked_div(i128::from(dt_secs))
        .and_then(|v| i64::try_from(v).ok())
        .unwrap_or(i64::MAX);

    if dist_m >= cfg.teleport_dist_m && dt_secs <= cfg.teleport_max_dt_secs {
        return PingEvalResult {
            status: PingStatus::Spoofed,
            spoof_reason: Some(SpoofReason::TeleportJump),
            dist_from_prev_m: dist_m,
            dt_secs,
            computed_speed_cms,
        };
    }
    if computed_speed_cms > cfg.max_speed_cms {
        return PingEvalResult {
            status: PingStatus::Spoofed,
            spoof_reason: Some(SpoofReason::ExcessiveSpeed),
            dist_from_prev_m: dist_m,
            dt_secs,
            computed_speed_cms,
        };
    }
    if dist_m < cfg.stationary_jitter_m {
        return PingEvalResult {
            status: PingStatus::Stationary,
            spoof_reason: None,
            dist_from_prev_m: dist_m,
            dt_secs,
            computed_speed_cms,
        };
    }
    PingEvalResult {
        status: PingStatus::Accepted,
        spoof_reason: None,
        dist_from_prev_m: dist_m,
        dt_secs,
        computed_speed_cms,
    }
}

/// Pure-integer α-β/EMA speed smoother (70% previous EMA + 30% fresh sample) clamped to safe urban bounds.
pub fn smooth_speed_cms(prev_ema_cms: i64, sample_cms: i64) -> i64 {
    let clamped_sample = sample_cms.clamp(250, 2_000);
    if prev_ema_cms <= 0 {
        return clamped_sample;
    }
    let blended = (i128::from(prev_ema_cms) * 7 + i128::from(clamped_sample) * 3) / 10;
    i64::try_from(blended).unwrap_or(clamped_sample).clamp(250, 2_000)
}
