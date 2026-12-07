//! Pure-`i128` tracking geometry: re-exports `storeos_stock_location::geo_math` core
//! primitives + integer bearing, Base32 Geohash, Polyline5/6 & point-to-segment distance.
//! Strictly zero floats (`f32`/`f64`) and zero slice indexing.

use storeos_kernel::types::EngineError;
pub use storeos_stock_location::geo_math::{
    atan2_scaled, cos_scaled, deg_e7_to_nrad, distance_meters_i128, is_point_in_polygon_i128,
    is_point_in_radius_m, isqrt_u128, sin_scaled, CoordE7, MAX_LAT_E7, MAX_LNG_E7, MIN_LAT_E7,
    MIN_LNG_E7, TRIG_SCALE,
};

const PI_NRAD: i128 = 3_141_592_654;
const GEOHASH_ALPHABET: &[u8] = b"0123456789bcdefghjkmnpqrstuvwxyz";
const GEOHASH_PRECISION_SCALE: i128 = 1_000_000_000;

/// Computes initial forward compass bearing from `a` to `b` in whole degrees `0..360`.
pub fn bearing_deg(a: CoordE7, b: CoordE7) -> i64 {
    if a == b {
        return 0;
    }
    let lat1 = deg_e7_to_nrad(i128::from(a.lat_e7));
    let lat2 = deg_e7_to_nrad(i128::from(b.lat_e7));
    let dlng = deg_e7_to_nrad(i128::from(b.lng_e7) - i128::from(a.lng_e7));
    let cos_lat1 = cos_scaled(lat1);
    let sin_lat1 = sin_scaled(lat1);
    let cos_lat2 = cos_scaled(lat2);
    let sin_lat2 = sin_scaled(lat2);
    let y = (sin_scaled(dlng) * cos_lat2) / TRIG_SCALE;
    let x = ((cos_lat1 * sin_lat2) - (((sin_lat1 * cos_lat2) / TRIG_SCALE) * cos_scaled(dlng)))
        / TRIG_SCALE;
    let rad_nrad = atan2_scaled(y, x);
    let deg = if rad_nrad >= 0 {
        (rad_nrad * 180 + PI_NRAD / 2) / PI_NRAD
    } else {
        (rad_nrad * 180 - PI_NRAD / 2) / PI_NRAD
    };
    i64::try_from(deg.rem_euclid(360)).unwrap_or(0)
}

/// Encodes `coord` into a pure-integer Base32 Geohash string (`1..=12` chars).
pub fn geohash_encode(coord: CoordE7, precision: usize) -> Result<String, EngineError> {
    coord.validate()?;
    if !(1..=12).contains(&precision) {
        return Err(EngineError::Validation {
            code: "INVALID_GEOHASH_PRECISION",
            message: "Geohash precision must be within 1..=12".to_string(),
        });
    }
    let mut min_lat = i128::from(MIN_LAT_E7) * GEOHASH_PRECISION_SCALE;
    let mut max_lat = i128::from(MAX_LAT_E7) * GEOHASH_PRECISION_SCALE;
    let mut min_lng = i128::from(MIN_LNG_E7) * GEOHASH_PRECISION_SCALE;
    let mut max_lng = i128::from(MAX_LNG_E7) * GEOHASH_PRECISION_SCALE;
    let lat_v = i128::from(coord.lat_e7) * GEOHASH_PRECISION_SCALE;
    let lng_v = i128::from(coord.lng_e7) * GEOHASH_PRECISION_SCALE;

    let mut out = String::with_capacity(precision);
    let mut is_lon = true;
    let mut bit_idx = 0_u8;
    let mut ch_val = 0_usize;

    while out.len() < precision {
        if is_lon {
            let mid = (min_lng + max_lng) / 2;
            if lng_v >= mid {
                ch_val = (ch_val << 1) | 1;
                min_lng = mid;
            } else {
                ch_val <<= 1;
                max_lng = mid;
            }
        } else {
            let mid = (min_lat + max_lat) / 2;
            if lat_v >= mid {
                ch_val = (ch_val << 1) | 1;
                min_lat = mid;
            } else {
                ch_val <<= 1;
                max_lat = mid;
            }
        }
        is_lon = !is_lon;
        bit_idx += 1;
        if bit_idx == 5 {
            let byte = GEOHASH_ALPHABET
                .get(ch_val)
                .copied()
                .ok_or_else(|| EngineError::Permanent("Geohash alphabet index out of range".into()))?;
            out.push(char::from(byte));
            bit_idx = 0;
            ch_val = 0;
        }
    }
    Ok(out)
}

/// Encodes `CoordE7` points into Google Encoded Polyline (`precision = 5` or `6`).
pub fn encode_polyline(points: &[CoordE7], precision: u8) -> Result<String, EngineError> {
    let divisor = polyline_divisor(precision)?;
    let mut out = String::with_capacity(points.len().saturating_mul(6));
    let mut prev_lat = 0_i64;
    let mut prev_lng = 0_i64;
    for pt in points {
        pt.validate()?;
        let lat_s = round_div_e7(pt.lat_e7, divisor);
        let lng_s = round_div_e7(pt.lng_e7, divisor);
        encode_signed_delta(lat_s.saturating_sub(prev_lat), &mut out);
        encode_signed_delta(lng_s.saturating_sub(prev_lng), &mut out);
        prev_lat = lat_s;
        prev_lng = lng_s;
    }
    Ok(out)
}

/// Decodes Google Encoded Polyline (`precision = 5` or `6`) cleanly without slice indexing.
pub fn decode_polyline(encoded: &str, precision: u8) -> Result<Vec<CoordE7>, EngineError> {
    let divisor = polyline_divisor(precision)?;
    let bytes = encoded.as_bytes();
    let mut pos = 0_usize;
    let mut lat_s = 0_i64;
    let mut lng_s = 0_i64;
    let mut pts = Vec::new();
    while pos < bytes.len() {
        let (dlat, next_pos) = decode_signed_delta(bytes, pos)?;
        let (dlng, next_pos2) = decode_signed_delta(bytes, next_pos)?;
        pos = next_pos2;
        lat_s = lat_s.checked_add(dlat).ok_or(EngineError::MathOverflow)?;
        lng_s = lng_s.checked_add(dlng).ok_or(EngineError::MathOverflow)?;
        let lat_e7 = lat_s.checked_mul(divisor).ok_or(EngineError::MathOverflow)?;
        let lng_e7 = lng_s.checked_mul(divisor).ok_or(EngineError::MathOverflow)?;
        pts.push(CoordE7::new(lat_e7, lng_e7)?);
    }
    Ok(pts)
}

/// Computes shortest distance in meters from `p` to line segment `a..b` using pure `i128` projection.
pub fn point_to_segment_distance_m(p: CoordE7, a: CoordE7, b: CoordE7) -> i64 {
    if a == b {
        return distance_meters_i128(p, a);
    }
    let cos_lat = cos_scaled(deg_e7_to_nrad(i128::from(a.lat_e7)));
    let to_mm = |pt: CoordE7| -> (i128, i128) {
        let dy = ((i128::from(pt.lat_e7) - i128::from(a.lat_e7)) * 111_195) / 10_000;
        let dx = (((i128::from(pt.lng_e7) - i128::from(a.lng_e7)) * 111_195) / 10_000 * cos_lat)
            / TRIG_SCALE;
        (dx, dy)
    };
    let (px, py) = to_mm(p);
    let (bx, by) = to_mm(b);
    let ab_sq = bx * bx + by * by;
    if ab_sq <= 0 {
        return distance_meters_i128(p, a);
    }
    let dot = (px * bx + py * by).clamp(0, ab_sq);
    let nx = (bx * dot) / ab_sq;
    let ny = (by * dot) / ab_sq;
    let dx_mm = (px - nx).unsigned_abs();
    let dy_mm = (py - ny).unsigned_abs();
    let dist_mm = isqrt_u128(dx_mm.pow(2) + dy_mm.pow(2));
    i64::try_from((dist_mm + 500) / 1_000).unwrap_or(i64::MAX)
}

fn polyline_divisor(precision: u8) -> Result<i64, EngineError> {
    match precision {
        5 => Ok(100),
        6 => Ok(10),
        _ => Err(EngineError::Validation {
            code: "INVALID_POLYLINE_PRECISION",
            message: "Polyline precision must be 5 or 6".to_string(),
        }),
    }
}

const fn round_div_e7(v: i64, div: i64) -> i64 {
    if v >= 0 {
        (v + div / 2) / div
    } else {
        (v - div / 2) / div
    }
}

fn encode_signed_delta(val: i64, out: &mut String) {
    let mut s = if val < 0 { !(val << 1) } else { val << 1 };
    while s >= 0x20 {
        let chunk = u8::try_from((0x20 | (s & 0x1F)) + 63).unwrap_or(b'?');
        out.push(char::from(chunk));
        s >>= 5;
    }
    let last = u8::try_from(s + 63).unwrap_or(b'?');
    out.push(char::from(last));
}

fn decode_signed_delta(bytes: &[u8], start: usize) -> Result<(i64, usize), EngineError> {
    let mut pos = start;
    let mut result = 0_i64;
    let mut shift = 0_u32;
    loop {
        let b = bytes.get(pos).copied().ok_or_else(|| EngineError::Validation {
            code: "TRUNCATED_POLYLINE",
            message: "Unexpected end of encoded polyline".to_string(),
        })?;
        pos += 1;
        if b < 63 {
            return Err(EngineError::Validation {
                code: "CORRUPT_POLYLINE_BYTE",
                message: "Invalid character byte in polyline".to_string(),
            });
        }
        let chunk = i64::from(b - 63);
        result |= (chunk & 0x1F)
            .checked_shl(shift)
            .ok_or(EngineError::MathOverflow)?;
        shift += 5;
        if chunk < 0x20 {
            break;
        }
        if shift > 60 {
            return Err(EngineError::MathOverflow);
        }
    }
    let val = if (result & 1) != 0 {
        !(result >> 1)
    } else {
        result >> 1
    };
    Ok((val, pos))
}
