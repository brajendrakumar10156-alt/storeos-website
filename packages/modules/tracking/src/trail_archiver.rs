//! LZ4 (`lz4_flex`) route trail archiver with `5_000` checkpoint bound, `1 MiB`
//! decompression bomb guard, CRC32 + XxHash64 verification, Google Polyline6 &
//! Backblaze B2 `ObjectArchivePort` persistence (`storeos-tracking`).

use crate::geo_e7::{distance_meters_i128, encode_polyline, CoordE7};
use crate::models_telemetry::RouteTrailArchiveDto;
use crate::repository_tasks::TasksRepository;
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::HashMap;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::types::{BoxLocal, DeliveryTaskId, EngineError, RequestContext, ShopId, UlidId};
use storeos_mod_common::{
    guard_write, row_i64, row_str, row_typed_id, sanitize_b2_object_key,
};
use twox_hash::XxHash64;

pub const MAX_ARCHIVE_CHECKPOINTS: usize = 5_000;
pub const MAX_DECOMPRESSED_TRAIL_BYTES: usize = 1_048_576;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrailCheckpoint {
    pub lat_e7: i64,
    pub lng_e7: i64,
    pub speed_cms: i64,
    pub heading_deg: i64,
    pub recorded_at_ms: i64,
}

pub trait ObjectArchivePort {
    fn put_compressed_trail<'a>(
        &'a self,
        shop_id: &'a ShopId,
        b2_key: &'a str,
        lz4_bytes: Vec<u8>,
    ) -> BoxLocal<'a, ()>;

    fn get_compressed_trail<'a>(
        &'a self,
        shop_id: &'a ShopId,
        b2_key: &'a str,
    ) -> BoxLocal<'a, Vec<u8>>;
}

#[derive(Debug, Default)]
pub struct MemoryObjectArchiveStore {
    pub objects: RefCell<HashMap<String, Vec<u8>>>,
}

impl ObjectArchivePort for MemoryObjectArchiveStore {
    fn put_compressed_trail<'a>(
        &'a self,
        _shop_id: &'a ShopId,
        b2_key: &'a str,
        lz4_bytes: Vec<u8>,
    ) -> BoxLocal<'a, ()> {
        Box::pin(async move {
            let clean_key = sanitize_b2_object_key(b2_key)?;
            self.objects.borrow_mut().insert(clean_key, lz4_bytes);
            Ok(())
        })
    }

    fn get_compressed_trail<'a>(
        &'a self,
        _shop_id: &'a ShopId,
        b2_key: &'a str,
    ) -> BoxLocal<'a, Vec<u8>> {
        Box::pin(async move {
            let clean_key = sanitize_b2_object_key(b2_key)?;
            self.objects
                .borrow()
                .get(&clean_key)
                .cloned()
                .ok_or_else(|| EngineError::NotFound {
                    entity: "trail_archive_object".to_string(),
                    id: clean_key,
                })
        })
    }
}

pub fn decompress_and_verify_trail(
    compressed: &[u8],
    expected_crc32: i64,
    expected_xxhash64_hex: &str,
) -> Result<Vec<TrailCheckpoint>, EngineError> {
    if compressed.len() < 4 || compressed.len() > MAX_DECOMPRESSED_TRAIL_BYTES {
        return Err(EngineError::Validation {
            code: "TRAIL_DECOMPRESSION_LIMIT",
            message: "Compressed trail payload length out of safe bounds".to_string(),
        });
    }
    let size_hdr = [
        compressed.first().copied().unwrap_or(0),
        compressed.get(1).copied().unwrap_or(0),
        compressed.get(2).copied().unwrap_or(0),
        compressed.get(3).copied().unwrap_or(0),
    ];
    let declared_len = usize::try_from(u32::from_le_bytes(size_hdr)).unwrap_or(usize::MAX);
    if declared_len == 0 || declared_len > MAX_DECOMPRESSED_TRAIL_BYTES {
        return Err(EngineError::Validation {
            code: "TRAIL_DECOMPRESSION_LIMIT",
            message: format!(
                "Declared trail uncompressed size {declared_len} exceeds {MAX_DECOMPRESSED_TRAIL_BYTES} bytes"
            ),
        });
    }
    let raw = lz4_flex::decompress_size_prepended(compressed).map_err(|e| EngineError::Validation {
        code: "CORRUPT_TRAIL_LZ4",
        message: format!("Failed to decompress LZ4 trail: {e}"),
    })?;
    if raw.len() > MAX_DECOMPRESSED_TRAIL_BYTES {
        return Err(EngineError::Validation {
            code: "TRAIL_DECOMPRESSION_LIMIT",
            message: "Decompressed trail exceeded 1 MiB ceiling".to_string(),
        });
    }
    let actual_crc = i64::from(crc32fast::hash(&raw));
    let actual_xxh = format!("{:016x}", XxHash64::oneshot(0, &raw));
    if actual_crc != expected_crc32 || actual_xxh != expected_xxhash64_hex.trim() {
        return Err(EngineError::Validation {
            code: "TRAIL_CHECKSUM_MISMATCH",
            message: "Trail CRC32 or XxHash64 verification failed".to_string(),
        });
    }
    serde_json::from_slice(&raw).map_err(|e| EngineError::Permanent(e.to_string()))
}

pub struct TrailArchiver;

impl TrailArchiver {
    pub async fn archive_task_trail(
        store: &dyn SqlStore,
        object_store: &dyn ObjectArchivePort,
        ctx: &RequestContext,
        task_id: &DeliveryTaskId,
        now_ms: i64,
        retention_days: i64,
    ) -> Result<RouteTrailArchiveDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "delivery_task", "update")?;
        let task = TasksRepository::find_task_by_id(store, &ctx.shop_id, task_id)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "delivery_task".to_string(),
                id: task_id.to_string(),
            })?;
        let rider_id = task.assigned_rider_id.ok_or_else(|| EngineError::Conflict {
            message: "Cannot archive trail without assigned rider".to_string(),
        })?;

        let limit_i64 = i64::try_from(MAX_ARCHIVE_CHECKPOINTS).unwrap_or(5_000);
        let res = store
            .query_all(
                "SELECT lat_e7, lng_e7, speed_cms, heading_deg, recorded_at_ms
                 FROM rider_location_pings
                 WHERE shop_id = ? AND delivery_task_id = ? AND ping_status = 'ACCEPTED'
                 ORDER BY recorded_at_ms ASC, seq_no ASC LIMIT ?",
                vec![(&ctx.shop_id).into(), task_id.into(), limit_i64.into()],
            )
            .await?;

        let mut points = Vec::with_capacity(res.rows.len());
        let mut coords = Vec::with_capacity(res.rows.len());
        let mut total_dist_m = 0_i64;
        let mut prev_coord: Option<CoordE7> = None;

        for row in &res.rows {
            let lat_e7 = row_i64(row, "lat_e7")?;
            let lng_e7 = row_i64(row, "lng_e7")?;
            let c = CoordE7::new(lat_e7, lng_e7)?;
            if let Some(p) = prev_coord {
                total_dist_m = total_dist_m.saturating_add(distance_meters_i128(p, c));
            }
            prev_coord = Some(c);
            coords.push(c);
            points.push(TrailCheckpoint {
                lat_e7,
                lng_e7,
                speed_cms: row_i64(row, "speed_cms")?,
                heading_deg: row_i64(row, "heading_deg")?,
                recorded_at_ms: row_i64(row, "recorded_at_ms")?,
            });
        }

        let polyline6 = if coords.is_empty() {
            String::new()
        } else {
            encode_polyline(&coords, 6)?
        };
        let duration_secs = match (points.first(), points.last()) {
            (Some(a), Some(b)) => b.recorded_at_ms.saturating_sub(a.recorded_at_ms) / 1_000,
            _ => 0,
        };
        let raw_json =
            serde_json::to_vec(&points).map_err(|e| EngineError::Permanent(e.to_string()))?;
        let uncompressed_bytes = i64::try_from(raw_json.len()).unwrap_or(0);
        let crc32_checksum = i64::from(crc32fast::hash(&raw_json));
        let xxhash64_hex = format!("{:016x}", XxHash64::oneshot(0, &raw_json));
        let compressed = lz4_flex::compress_prepend_size(&raw_json);
        let compressed_bytes = i64::try_from(compressed.len()).unwrap_or(0);

        let b2_object_key =
            sanitize_b2_object_key(&format!("shops/{}/trails/{}/{now_ms}.lz4", ctx.shop_id, task_id))?;
        object_store
            .put_compressed_trail(&ctx.shop_id, &b2_object_key, compressed.clone())
            .await?;

        let blob_preview = if compressed.len() <= 2048 {
            hex::encode(&compressed)
        } else {
            String::new()
        };
        let arch_id = UlidId::new().to_string();
        let point_count = i64::try_from(points.len()).unwrap_or(0);
        let expires_at_ms = now_ms.saturating_add(retention_days.max(1).saturating_mul(86_400_000));

        store
            .exec_batch_atomic(vec![SqlStmt::new(
                "INSERT INTO route_trail_archives (id, shop_id, rider_id, delivery_task_id, compression_codec, b2_object_key, encoded_polyline6, compressed_blob_b64, uncompressed_bytes, compressed_bytes, point_count, total_distance_m, duration_secs, crc32_checksum, xxhash64_hex, archived_at_ms, expires_at_ms, created_at_ms)
                 VALUES (?, ?, ?, ?, 'LZ4_FLEX', ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                 ON CONFLICT(shop_id, delivery_task_id) DO UPDATE SET
                   b2_object_key = excluded.b2_object_key,
                   encoded_polyline6 = excluded.encoded_polyline6,
                   compressed_blob_b64 = excluded.compressed_blob_b64,
                   uncompressed_bytes = excluded.uncompressed_bytes,
                   compressed_bytes = excluded.compressed_bytes,
                   point_count = excluded.point_count,
                   total_distance_m = excluded.total_distance_m,
                   duration_secs = excluded.duration_secs,
                   crc32_checksum = excluded.crc32_checksum,
                   xxhash64_hex = excluded.xxhash64_hex,
                   archived_at_ms = excluded.archived_at_ms",
                vec![
                    arch_id.into(),
                    (&ctx.shop_id).into(),
                    (&rider_id).into(),
                    task_id.into(),
                    b2_object_key.clone().into(),
                    polyline6.clone().into(),
                    blob_preview.into(),
                    uncompressed_bytes.into(),
                    compressed_bytes.into(),
                    point_count.into(),
                    total_dist_m.into(),
                    duration_secs.into(),
                    crc32_checksum.into(),
                    xxhash64_hex.clone().into(),
                    now_ms.into(),
                    expires_at_ms.into(),
                    now_ms.into(),
                ],
            )])
            .await?;

        let row = store
            .query_one_opt(
                "SELECT id, shop_id, rider_id, delivery_task_id, b2_object_key, encoded_polyline6, compressed_blob_b64, uncompressed_bytes, compressed_bytes, point_count, total_distance_m, duration_secs, crc32_checksum, xxhash64_hex, archived_at_ms
                 FROM route_trail_archives WHERE shop_id = ? AND delivery_task_id = ?",
                vec![(&ctx.shop_id).into(), task_id.into()],
            )
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "route_trail_archive".to_string(),
                id: task_id.to_string(),
            })?;

        Ok(RouteTrailArchiveDto {
            id: row_str(&row, "id")?,
            shop_id: row_typed_id(&row, "shop_id")?,
            rider_id: row_typed_id(&row, "rider_id")?,
            delivery_task_id: row_typed_id(&row, "delivery_task_id")?,
            b2_object_key: row_str(&row, "b2_object_key")?,
            encoded_polyline6: row_str(&row, "encoded_polyline6")?,
            compressed_blob_b64: row_str(&row, "compressed_blob_b64")?,
            uncompressed_bytes: row_i64(&row, "uncompressed_bytes")?,
            compressed_bytes: row_i64(&row, "compressed_bytes")?,
            point_count: row_i64(&row, "point_count")?,
            total_distance_m: row_i64(&row, "total_distance_m")?,
            duration_secs: row_i64(&row, "duration_secs")?,
            crc32_checksum: row_i64(&row, "crc32_checksum")?,
            xxhash64_hex: row_str(&row, "xxhash64_hex")?,
            archived_at_ms: row_i64(&row, "archived_at_ms")?,
        })
    }
}
