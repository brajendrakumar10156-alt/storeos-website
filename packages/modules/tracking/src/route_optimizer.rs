//! Lock-partitioned Nearest-Neighbor + bounded 2-Opt delivery route optimizer (`storeos-tracking`).
//! Keeps `locked == true` anchor stops fixed at their exact indices while optimizing segments
//! cleanly between anchors (`0` floats, `0` slice indexing, deterministic WASM CPU budget).

use crate::geo_e7::{distance_meters_i128, CoordE7};
use serde::{Deserialize, Serialize};
use storeos_kernel::types::EngineError;

const MAX_OPTIMIZE_STOPS: usize = 64;
const MAX_TWO_OPT_PASSES: usize = 24;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StopCandidate {
    pub id: String,
    pub coord: CoordE7,
    pub locked: bool,
    pub original_seq: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OptimizedStopResult {
    pub id: String,
    pub coord: CoordE7,
    pub locked: bool,
    pub sequence_no: usize,
    pub leg_distance_m: i64,
}

/// Partitions `stops` at `locked == true` anchors and optimizes unlocked segments via
/// Nearest-Neighbor + bounded 2-Opt swaps.
pub fn optimize_route_stops(
    start_coord: CoordE7,
    stops: &[StopCandidate],
) -> Result<Vec<OptimizedStopResult>, EngineError> {
    start_coord.validate()?;
    if stops.len() > MAX_OPTIMIZE_STOPS {
        return Err(EngineError::Validation {
            code: "TOO_MANY_ROUTE_STOPS",
            message: format!("Cannot optimize more than {MAX_OPTIMIZE_STOPS} stops at once"),
        });
    }
    for s in stops {
        s.coord.validate()?;
    }
    if stops.is_empty() {
        return Ok(Vec::new());
    }

    let mut ordered: Vec<&StopCandidate> = Vec::with_capacity(stops.len());
    let mut segment: Vec<&StopCandidate> = Vec::new();
    let mut anchor = start_coord;

    for stop in stops {
        if stop.locked {
            let opt_seg = optimize_segment(anchor, &segment);
            ordered.extend(opt_seg);
            segment.clear();
            ordered.push(stop);
            anchor = stop.coord;
        } else {
            segment.push(stop);
        }
    }
    if !segment.is_empty() {
        ordered.extend(optimize_segment(anchor, &segment));
    }

    let mut out = Vec::with_capacity(ordered.len());
    let mut prev = start_coord;
    for (idx, stop) in ordered.into_iter().enumerate() {
        let leg = distance_meters_i128(prev, stop.coord);
        prev = stop.coord;
        out.push(OptimizedStopResult {
            id: stop.id.clone(),
            coord: stop.coord,
            locked: stop.locked,
            sequence_no: idx + 1,
            leg_distance_m: leg,
        });
    }
    Ok(out)
}

fn optimize_segment<'a>(entry: CoordE7, segment: &[&'a StopCandidate]) -> Vec<&'a StopCandidate> {
    if segment.len() <= 1 {
        return segment.to_vec();
    }
    let mut remaining: Vec<&'a StopCandidate> = segment.to_vec();
    let mut route: Vec<&'a StopCandidate> = Vec::with_capacity(segment.len());
    let mut cur = entry;

    while !remaining.is_empty() {
        let mut best_idx = 0_usize;
        let mut best_dist = i64::MAX;
        for (i, cand) in remaining.iter().enumerate() {
            let d = distance_meters_i128(cur, cand.coord);
            if d < best_dist {
                best_dist = d;
                best_idx = i;
            }
        }
        let chosen = remaining.remove(best_idx);
        cur = chosen.coord;
        route.push(chosen);
    }

    if route.len() >= 3 {
        run_bounded_two_opt(entry, &mut route);
    }
    route
}

fn run_bounded_two_opt(entry: CoordE7, route: &mut [&StopCandidate]) {
    let n = route.len();
    for _ in 0..MAX_TWO_OPT_PASSES {
        let mut improved = false;
        let mut best_len = route_total_m(entry, route);
        for i in 0..n.saturating_sub(1) {
            for j in (i + 1)..n {
                if let Some(sub) = route.get_mut(i..=j) {
                    sub.reverse();
                }
                let cand_len = route_total_m(entry, route);
                if cand_len < best_len {
                    best_len = cand_len;
                    improved = true;
                } else if let Some(sub) = route.get_mut(i..=j) {
                    sub.reverse();
                }
            }
        }
        if !improved {
            break;
        }
    }
}

fn route_total_m(entry: CoordE7, route: &[&StopCandidate]) -> i64 {
    let mut total = 0_i64;
    let mut prev = entry;
    for s in route {
        total = total.saturating_add(distance_meters_i128(prev, s.coord));
        prev = s.coord;
    }
    total
}
