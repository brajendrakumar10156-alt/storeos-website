//! Pure-`i128` `CoordE7` integer geometry (`angle_nrad` minimax trig, `isqrt_u128`,
//! `< 50 km` equirectangular & pan-India Haversine distance, radius & polygon PIP).

use serde::{Deserialize, Serialize};
use storeos_kernel::types::{EngineError, GeofenceZoneId, LocationId, ShopId};
use crate::models::StockLocationDto;

pub const MIN_LAT_E7: i64 = -900_000_000;
pub const MAX_LAT_E7: i64 = 900_000_000;
pub const MIN_LNG_E7: i64 = -1_800_000_000;
pub const MAX_LNG_E7: i64 = 1_800_000_000;
pub const MAX_GEOFENCE_RADIUS_M: i64 = 500_000;
pub const MIN_POLYGON_VERTICES: usize = 3;
pub const MAX_POLYGON_VERTICES: usize = 256;
pub const TRIG_SCALE: i128 = 1_000_000_000;
pub const EARTH_RADIUS_M: i128 = 6_371_000;

const S15: i128 = 1_000_000_000_000_000;
const S18: i128 = 1_000_000_000_000_000_000;
const TWO_PI_NRAD: i128 = 6_283_185_307;
const PI_NRAD: i128 = 3_141_592_654;
const HALF_PI_NRAD: i128 = 1_570_796_327;
const PI_S15: i128 = 3_141_592_653_589_793;
const TWO_PI_S15: i128 = 6_283_185_307_179_586;
const HALF_PI_S15: i128 = 1_570_796_326_794_897;
const QUARTER_PI_S15: i128 = 785_398_163_397_448;
const TAN_PI_12_S15: i128 = 267_949_192_431_123;
const SQRT3_S15: i128 = 1_732_050_807_568_877;
const PI_6_S15: i128 = 523_598_775_598_299;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoordE7 {
    pub lat_e7: i64,
    pub lng_e7: i64,
}

impl CoordE7 {
    pub fn new(lat_e7: i64, lng_e7: i64) -> Result<Self, EngineError> {
        let coord = Self { lat_e7, lng_e7 };
        coord.validate()?;
        Ok(coord)
    }

    pub fn validate(&self) -> Result<(), EngineError> {
        if !(MIN_LAT_E7..=MAX_LAT_E7).contains(&self.lat_e7) {
            return Err(EngineError::Validation {
                code: "INVALID_COORD_E7",
                message: format!("lat_e7 {} out of [{MIN_LAT_E7}..={MAX_LAT_E7}]", self.lat_e7),
            });
        }
        if !(MIN_LNG_E7..=MAX_LNG_E7).contains(&self.lng_e7) {
            return Err(EngineError::Validation {
                code: "INVALID_COORD_E7",
                message: format!("lng_e7 {} out of [{MIN_LNG_E7}..={MAX_LNG_E7}]", self.lng_e7),
            });
        }
        Ok(())
    }
}

pub const fn isqrt_u128(n: u128) -> u128 {
    let mut op = n;
    let mut res = 0_u128;
    let mut one = 1_u128 << 126;
    while one > op {
        one >>= 2;
    }
    while one != 0 {
        if op >= res + one {
            op -= res + one;
            res = (res >> 1) + one;
        } else {
            res >>= 1;
        }
        one >>= 2;
    }
    res
}

pub fn deg_e7_to_nrad(deg_e7: i128) -> i128 {
    const DEN_E12: i128 = 18_000_000_000_000;
    const PI_E13: i128 = 31_415_926_535_898;
    if deg_e7 >= 0 {
        (deg_e7 * PI_E13 + DEN_E12 / 2) / DEN_E12
    } else {
        (deg_e7 * PI_E13 - DEN_E12 / 2) / DEN_E12
    }
}

fn deg_e7_to_prad(deg_e7: i128) -> i128 {
    const DEN: i128 = 1_800_000_000_000;
    if deg_e7 >= 0 {
        (deg_e7 * PI_S15 + DEN / 2) / DEN
    } else {
        (deg_e7 * PI_S15 - DEN / 2) / DEN
    }
}

fn sin_poly_s15(x: i128) -> i128 {
    let x2 = (x * x) / S15;
    let mut t = S15 - (x2 / 110);
    t = S15 - (x2 * t) / (72 * S15);
    t = S15 - (x2 * t) / (42 * S15);
    t = S15 - (x2 * t) / (20 * S15);
    t = S15 - (x2 * t) / (6 * S15);
    (x * t) / S15
}

fn cos_poly_s15(x: i128) -> i128 {
    let x2 = (x * x) / S15;
    let mut t = S15 - (x2 / 132);
    t = S15 - (x2 * t) / (90 * S15);
    t = S15 - (x2 * t) / (56 * S15);
    t = S15 - (x2 * t) / (30 * S15);
    t = S15 - (x2 * t) / (12 * S15);
    S15 - (x2 * t) / (2 * S15)
}

fn trig_from_s15(p_s15: i128) -> i128 {
    let (sign, q) = if p_s15 <= HALF_PI_S15 {
        (1_i128, p_s15)
    } else if p_s15 <= PI_S15 {
        (1_i128, PI_S15 - p_s15)
    } else if p_s15 <= PI_S15 + HALF_PI_S15 {
        (-1_i128, p_s15 - PI_S15)
    } else {
        (-1_i128, TWO_PI_S15 - p_s15)
    };
    let mag = if q <= QUARTER_PI_S15 {
        sin_poly_s15(q)
    } else {
        cos_poly_s15(HALF_PI_S15 - q)
    };
    sign * ((mag + 500_000) / 1_000_000)
}

pub fn sin_scaled(angle_nrad: i128) -> i128 {
    let rem = ((angle_nrad % TWO_PI_NRAD) + TWO_PI_NRAD) % TWO_PI_NRAD;
    trig_from_s15(rem * 1_000_000)
}

pub fn cos_scaled(angle_nrad: i128) -> i128 {
    let rem = ((angle_nrad % TWO_PI_NRAD) + TWO_PI_NRAD) % TWO_PI_NRAD;
    trig_from_s15((rem * 1_000_000 + HALF_PI_S15) % TWO_PI_S15)
}

fn atan_small_s15(u_s15: i128) -> i128 {
    let sign = if u_s15 < 0 { -1_i128 } else { 1_i128 };
    let u = u_s15.abs();
    let u2 = (u * u) / S15;
    let p2 = (u2 * u2) / S15;
    let p3 = (p2 * u2) / S15;
    let p4 = (p3 * u2) / S15;
    let p5 = (p4 * u2) / S15;
    let p6 = (p5 * u2) / S15;
    let sum = S15 - (u2 / 3) + (p2 / 5) - (p3 / 7) + (p4 / 9) - (p5 / 11) + (p6 / 13);
    sign * ((u * sum) / S15)
}

pub fn atan2_scaled(y: i128, x: i128) -> i128 {
    if x == 0 && y == 0 {
        return 0;
    }
    if x == 0 {
        return if y > 0 { HALF_PI_NRAD } else { -HALF_PI_NRAD };
    }
    if y == 0 {
        return if x > 0 { 0 } else { PI_NRAD };
    }
    let ax = x.unsigned_abs();
    let ay = y.unsigned_abs();
    let (num, den) = if ay <= ax { (ay, ax) } else { (ax, ay) };
    let bits = 128_u32.saturating_sub(den.leading_zeros());
    let (ns, ds) = if bits > 60 {
        let sh = bits - 60;
        (num >> sh, (den >> sh).max(1))
    } else {
        (num, den)
    };
    let t_s15 = i128::try_from((ns * (S15 as u128)) / ds).unwrap_or(S15);
    let oct_s15 = if t_s15 <= TAN_PI_12_S15 {
        atan_small_s15(t_s15)
    } else {
        let u_s15 = (t_s15 * SQRT3_S15 - S15 * S15) / (SQRT3_S15 + t_s15);
        PI_6_S15 + atan_small_s15(u_s15)
    };
    let quad = if ay > ax { HALF_PI_S15 - oct_s15 } else { oct_s15 };
    let signed = match (x >= 0, y >= 0) {
        (true, true) => quad,
        (false, true) => PI_S15 - quad,
        (false, false) => -(PI_S15 - quad),
        (true, false) => -quad,
    };
    if signed >= 0 {
        (signed + 500_000) / 1_000_000
    } else {
        (signed - 500_000) / 1_000_000
    }
}

fn delta_lng_wrapped_e7(a: CoordE7, b: CoordE7) -> i128 {
    let mut dlng = i128::from(b.lng_e7) - i128::from(a.lng_e7);
    if dlng > i128::from(MAX_LNG_E7) {
        dlng -= 3_600_000_000;
    } else if dlng < i128::from(MIN_LNG_E7) {
        dlng += 3_600_000_000;
    }
    dlng
}

fn equirect_dx_dy_mm(a: CoordE7, b: CoordE7) -> (i128, i128) {
    let dlat_e7 = i128::from(b.lat_e7) - i128::from(a.lat_e7);
    let dlng_e7 = delta_lng_wrapped_e7(a, b);
    let lat_mid_nrad = deg_e7_to_nrad((i128::from(a.lat_e7) + i128::from(b.lat_e7)) / 2);
    let cos_lat = cos_scaled(lat_mid_nrad);
    let dy_mm = (deg_e7_to_prad(dlat_e7) * EARTH_RADIUS_M) / TRIG_SCALE;
    let dx_mm = (((deg_e7_to_prad(dlng_e7) * EARTH_RADIUS_M) / TRIG_SCALE) * cos_lat) / TRIG_SCALE;
    (dx_mm, dy_mm)
}

pub fn distance_meters_i128(a: CoordE7, b: CoordE7) -> i64 {
    let dlat_e7 = i128::from(b.lat_e7) - i128::from(a.lat_e7);
    let dlng_e7 = delta_lng_wrapped_e7(a, b);
    if dlat_e7.abs() <= 5_000_000 && dlng_e7.abs() <= 5_000_000 {
        let (dx_mm, dy_mm) = equirect_dx_dy_mm(a, b);
        let sq = dx_mm.unsigned_abs().pow(2) + dy_mm.unsigned_abs().pow(2);
        let dist_mm = isqrt_u128(sq);
        return i64::try_from((dist_mm + 500) / 1_000).unwrap_or(i64::MAX);
    }
    let sin_dlat2 = sin_scaled(deg_e7_to_nrad(dlat_e7) / 2);
    let sin_dlng2 = sin_scaled(deg_e7_to_nrad(dlng_e7) / 2);
    let cos_lat1 = cos_scaled(deg_e7_to_nrad(i128::from(a.lat_e7)));
    let cos_lat2 = cos_scaled(deg_e7_to_nrad(i128::from(b.lat_e7)));
    let cos_prod = (cos_lat1 * cos_lat2) / TRIG_SCALE;
    let sin2_lng = (sin_dlng2 * sin_dlng2) / TRIG_SCALE;
    let h = (sin_dlat2 * sin_dlat2 + cos_prod * sin2_lng).clamp(0, S18);
    let sq_h = i128::try_from(isqrt_u128(u128::try_from(h).unwrap_or(0))).unwrap_or(0);
    let sq_1mh = i128::try_from(isqrt_u128(u128::try_from(S18 - h).unwrap_or(0))).unwrap_or(0);
    let c_nrad = 2 * atan2_scaled(sq_h, sq_1mh);
    i64::try_from((c_nrad * EARTH_RADIUS_M + 500_000_000) / TRIG_SCALE).unwrap_or(i64::MAX)
}

pub fn is_point_in_radius_m(center: CoordE7, point: CoordE7, radius_m: i64) -> bool {
    if radius_m <= 0 {
        return false;
    }
    let dlat_e7 = i128::from(point.lat_e7) - i128::from(center.lat_e7);
    let dlng_e7 = delta_lng_wrapped_e7(center, point);
    if dlat_e7.abs() <= 5_000_000 && dlng_e7.abs() <= 5_000_000 && radius_m <= 50_000 {
        let (dx_mm, dy_mm) = equirect_dx_dy_mm(center, point);
        let r_mm = i128::from(radius_m) * 1_000;
        return dx_mm * dx_mm + dy_mm * dy_mm <= r_mm * r_mm;
    }
    let dist = i128::from(distance_meters_i128(center, point));
    let r = i128::from(radius_m);
    dist * dist <= r * r
}

pub fn validate_polygon(vertices: &[CoordE7]) -> Result<(), EngineError> {
    if !(MIN_POLYGON_VERTICES..=MAX_POLYGON_VERTICES).contains(&vertices.len()) {
        return Err(EngineError::Validation {
            code: "INVALID_GEOFENCE_POLYGON",
            message: format!(
                "Polygon must contain {MIN_POLYGON_VERTICES}..={MAX_POLYGON_VERTICES} vertices"
            ),
        });
    }
    for v in vertices {
        v.validate()?;
    }
    Ok(())
}

pub fn is_point_in_polygon_i128(point: CoordE7, polygon: &[CoordE7]) -> bool {
    if !(MIN_POLYGON_VERTICES..=MAX_POLYGON_VERTICES).contains(&polygon.len()) {
        return false;
    }
    let Some(mut prev) = polygon.last().copied() else {
        return false;
    };
    let mut inside = false;
    let px = i128::from(point.lng_e7);
    let py = i128::from(point.lat_e7);
    for &curr in polygon {
        let xi = i128::from(curr.lng_e7);
        let yi = i128::from(curr.lat_e7);
        let xj = i128::from(prev.lng_e7);
        let yj = i128::from(prev.lat_e7);
        let cross = (xj - xi) * (py - yi) - (yj - yi) * (px - xi);
        if cross == 0
            && px >= xi.min(xj)
            && px <= xi.max(xj)
            && py >= yi.min(yj)
            && py <= yi.max(yj)
        {
            return true;
        }
        if (yi > py) != (yj > py) && ((yj > yi && cross > 0) || (yi > yj && cross < 0)) {
            inside = !inside;
        }
        prev = curr;
    }
    inside
}

pub fn validate_radius_m(radius_m: i64) -> Result<(), EngineError> {
    if !(1..=MAX_GEOFENCE_RADIUS_M).contains(&radius_m) {
        return Err(EngineError::Validation {
            code: "INVALID_GEOFENCE_RADIUS",
            message: format!("Geofence radius_m must be in 1..={MAX_GEOFENCE_RADIUS_M}"),
        });
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GeofenceZoneKind {
    Radius,
    Polygon,
    Hyperlocal,
}

impl GeofenceZoneKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Radius => "RADIUS",
            Self::Polygon => "POLYGON",
            Self::Hyperlocal => "HYPERLOCAL",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "RADIUS" => Ok(Self::Radius),
            "POLYGON" => Ok(Self::Polygon),
            "HYPERLOCAL" => Ok(Self::Hyperlocal),
            _ => Err(EngineError::Validation {
                code: "INVALID_GEOFENCE_ZONE_KIND",
                message: format!("Unsupported geofence zone kind '{raw}'"),
            }),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StockLocationGeofenceDto {
    pub id: GeofenceZoneId,
    pub shop_id: ShopId,
    pub stock_location_id: LocationId,
    pub name: String,
    pub zone_kind: GeofenceZoneKind,
    pub radius_m: Option<i64>,
    pub polygon: Vec<CoordE7>,
    pub priority_rank: i32,
    pub is_active: bool,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StockLocationGeoDto {
    pub location: StockLocationDto,
    pub coord: Option<CoordE7>,
    pub geofence_radius_m: Option<i64>,
    pub geofence_polygon: Vec<CoordE7>,
    pub address_coord: Option<CoordE7>,
    pub address_geolocalized_at_ms: Option<i64>,
    pub geofences: Vec<StockLocationGeofenceDto>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GeofenceRuleInput {
    pub name: String,
    pub zone_kind: GeofenceZoneKind,
    pub radius_m: Option<i64>,
    #[serde(default)]
    pub polygon: Vec<CoordE7>,
    pub priority_rank: Option<i32>,
    pub is_active: Option<bool>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SetLocationGeofenceInput {
    pub coord: Option<CoordE7>,
    pub geofence_radius_m: Option<i64>,
    pub geofence_polygon: Option<Vec<CoordE7>>,
    pub address_coord: Option<CoordE7>,
    #[serde(default)]
    pub zones: Vec<GeofenceRuleInput>,
    pub replace_zones: bool,
    pub expected_version: Option<i64>,
}
