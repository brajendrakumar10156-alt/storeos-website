//! D1/SQLite repository layer for `file_uploads`: tenant-scoped storage accounting,
//! bounded multi-filter pagination, fail-closed storefront scoping, and atomic SQL builders.

use crate::models::{FileAccess, FileFilter, FilePurpose, FileRecordDto, FileStatus};
use serde_json::{Map, Value};
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::types::{EngineError, FileId, PaginatedResponse, ShopId};
use storeos_mod_common::{
    dedup_typed_ids, normalize_limit_offset, row_bool, row_i64, row_json_map, row_opt_i64,
    row_opt_str, row_str, row_typed_id,
};

const FILTER_ID_CHUNK: usize = 40;

pub struct FileRepository;

impl FileRepository {
    pub async fn sum_active_storage_bytes(
        store: &dyn SqlStore,
        shop_id: &ShopId,
    ) -> Result<i64, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT COALESCE(SUM(size_bytes), 0) AS total_bytes FROM file_uploads WHERE shop_id = ? AND deleted_at_ms IS NULL",
                vec![shop_id.into()],
            )
            .await?;
        Ok(row
            .as_ref()
            .and_then(|r| row_i64(r, "total_bytes").ok())
            .unwrap_or(0)
            .max(0))
    }

    pub async fn find_by_id(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        file_id: &FileId,
        with_deleted: bool,
    ) -> Result<Option<FileRecordDto>, EngineError> {
        let mut sql = String::from(
            "SELECT id, shop_id, object_key, file_name, mime_type, purpose, access, status, available, size_bytes, sha256_hex, public_url, seo_slug, width_px, height_px, duration_secs, provider_id, metadata_json, version, created_at_ms, updated_at_ms, deleted_at_ms FROM file_uploads WHERE shop_id = ? AND id = ?",
        );
        if !with_deleted {
            sql.push_str(" AND deleted_at_ms IS NULL");
        }
        let opt = store
            .query_one_opt(&sql, vec![shop_id.into(), file_id.into()])
            .await?;
        opt.as_ref().map(parse_file_row).transpose()
    }

    pub async fn find_by_id_or_key(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        id_or_key: &str,
        with_deleted: bool,
    ) -> Result<Option<FileRecordDto>, EngineError> {
        let trimmed = id_or_key.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        let mut sql = String::from(
            "SELECT id, shop_id, object_key, file_name, mime_type, purpose, access, status, available, size_bytes, sha256_hex, public_url, seo_slug, width_px, height_px, duration_secs, provider_id, metadata_json, version, created_at_ms, updated_at_ms, deleted_at_ms FROM file_uploads WHERE shop_id = ? AND (id = ? OR object_key = ?)",
        );
        if !with_deleted {
            sql.push_str(" AND deleted_at_ms IS NULL");
        }
        let opt = store
            .query_one_opt(&sql, vec![shop_id.into(), trimmed.into(), trimmed.into()])
            .await?;
        opt.as_ref().map(parse_file_row).transpose()
    }

    pub async fn find_many_by_ids(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        ids: &[FileId],
        with_deleted: bool,
    ) -> Result<Vec<FileRecordDto>, EngineError> {
        let unique = dedup_typed_ids(ids);
        if unique.is_empty() {
            return Ok(Vec::new());
        }
        let mut out = Vec::with_capacity(unique.len());
        for chunk in unique.chunks(FILTER_ID_CHUNK) {
            let placeholders = vec!["?"; chunk.len()].join(", ");
            let mut sql = format!(
                "SELECT id, shop_id, object_key, file_name, mime_type, purpose, access, status, available, size_bytes, sha256_hex, public_url, seo_slug, width_px, height_px, duration_secs, provider_id, metadata_json, version, created_at_ms, updated_at_ms, deleted_at_ms FROM file_uploads WHERE shop_id = ? AND id IN ({placeholders})"
            );
            if !with_deleted {
                sql.push_str(" AND deleted_at_ms IS NULL");
            }
            let mut params: Vec<SqlValue> = Vec::with_capacity(chunk.len() + 1);
            params.push(shop_id.into());
            for id in chunk {
                params.push(id.into());
            }
            let rows = store.query_all(&sql, params).await?;
            for row in &rows.rows {
                out.push(parse_file_row(row)?);
            }
        }
        Ok(out)
    }

    pub async fn list_and_count(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        filter: &FileFilter,
        force_public_only: bool,
    ) -> Result<PaginatedResponse<FileRecordDto>, EngineError> {
        let (page, limit, offset) = normalize_limit_offset(filter.take, filter.skip, 50)?;
        let unique_ids = dedup_typed_ids(&filter.ids);
        if unique_ids.len() > FILTER_ID_CHUNK {
            return Err(EngineError::Validation {
                code: "TOO_MANY_FILE_IDS",
                message: format!("File ID filter supports at most {FILTER_ID_CHUNK} IDs"),
            });
        }

        let mut where_sql = String::from("WHERE shop_id = ?");
        let mut params: Vec<SqlValue> = vec![shop_id.into()];

        if force_public_only {
            where_sql.push_str(
                " AND deleted_at_ms IS NULL AND access = 'public' AND status = 'READY' AND available = 1 AND purpose IN ('PRODUCT_MEDIA', 'STOREFRONT_BUNDLE')",
            );
        } else {
            if !filter.with_deleted {
                where_sql.push_str(" AND deleted_at_ms IS NULL");
            }
            if let Some(access) = filter.access {
                where_sql.push_str(" AND access = ?");
                params.push(access.as_str().into());
            }
            if let Some(status) = filter.status {
                where_sql.push_str(" AND status = ?");
                params.push(status.as_str().into());
            }
        }

        if let Some(purpose) = filter.purpose {
            where_sql.push_str(" AND purpose = ?");
            params.push(purpose.as_str().into());
        }

        if !unique_ids.is_empty() {
            let placeholders = vec!["?"; unique_ids.len()].join(", ");
            where_sql.push_str(&format!(" AND id IN ({placeholders})"));
            for id in &unique_ids {
                params.push(id.into());
            }
        }

        if let Some(q) = filter.q.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            let escaped = escape_like_pattern(&q.to_ascii_lowercase());
            let pat = format!("%{escaped}%");
            where_sql.push_str(
                " AND (LOWER(file_name) LIKE ? ESCAPE '\\' OR LOWER(object_key) LIKE ? ESCAPE '\\' OR LOWER(COALESCE(seo_slug, '')) LIKE ? ESCAPE '\\')",
            );
            params.push(pat.clone().into());
            params.push(pat.clone().into());
            params.push(pat.into());
        }

        let count_sql = format!("SELECT COUNT(1) AS total_count FROM file_uploads {where_sql}");
        let count_row = store.query_one_opt(&count_sql, params.clone()).await?;
        let total = count_row
            .as_ref()
            .and_then(|r| row_i64(r, "total_count").ok())
            .and_then(|n| u64::try_from(n).ok())
            .unwrap_or(0);

        let list_sql = format!(
            "SELECT id, shop_id, object_key, file_name, mime_type, purpose, access, status, available, size_bytes, sha256_hex, public_url, seo_slug, width_px, height_px, duration_secs, provider_id, metadata_json, version, created_at_ms, updated_at_ms, deleted_at_ms FROM file_uploads {where_sql} ORDER BY created_at_ms DESC, id DESC LIMIT ? OFFSET ?"
        );
        params.push(limit.into());
        params.push(offset.into());
        let rows = store.query_all(&list_sql, params).await?;
        let items: Vec<FileRecordDto> = rows
            .rows
            .iter()
            .map(parse_file_row)
            .collect::<Result<Vec<_>, _>>()?;

        Ok(PaginatedResponse {
            items,
            count: total,
            offset: filter.skip,
            limit: page.into(),
            next_cursor: None,
        })
    }

    pub fn insert_stmt(record: &FileRecordDto) -> Result<SqlStmt, EngineError> {
        let metadata_json = serde_json::to_string(&record.metadata)
            .map_err(|e| EngineError::Permanent(format!("Failed to encode file metadata: {e}")))?;
        Ok(SqlStmt::new(
            "INSERT INTO file_uploads (
                id, shop_id, object_key, file_name, mime_type, purpose, access, status, available,
                size_bytes, sha256_hex, public_url, seo_slug, width_px, height_px, duration_secs,
                provider_id, metadata_json, version, created_at_ms, updated_at_ms, deleted_at_ms
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            vec![
                (&record.id).into(),
                (&record.shop_id).into(),
                record.object_key.clone().into(),
                record.file_name.clone().into(),
                record.mime_type.clone().into(),
                record.purpose.as_str().into(),
                record.access.as_str().into(),
                record.status.as_str().into(),
                record.available.into(),
                record.size_bytes.into(),
                record.sha256_hex.clone().into(),
                record.url.clone().into(),
                opt_text_sql(record.seo_slug.as_deref()),
                opt_u32_sql(record.width_px),
                opt_u32_sql(record.height_px),
                opt_u32_sql(record.duration_secs),
                record.provider_id.clone().into(),
                metadata_json.into(),
                record.version.into(),
                record.created_at_ms.into(),
                record.updated_at_ms.into(),
                opt_i64_sql(record.deleted_at_ms),
            ],
        ))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn confirm_upload_stmt(
        shop_id: &ShopId,
        file_id: &FileId,
        expected_version: i64,
        actual_size_bytes: i64,
        sha256_hex: &str,
        width_px: Option<u32>,
        height_px: Option<u32>,
        duration_secs: Option<u32>,
        now_ms: i64,
    ) -> SqlStmt {
        SqlStmt::new(
            "UPDATE file_uploads
             SET status = 'READY', available = 1, size_bytes = ?, sha256_hex = ?,
                 width_px = COALESCE(?, width_px), height_px = COALESCE(?, height_px),
                 duration_secs = COALESCE(?, duration_secs),
                 version = version + 1, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL",
            vec![
                actual_size_bytes.into(),
                sha256_hex.into(),
                opt_u32_sql(width_px),
                opt_u32_sql(height_px),
                opt_u32_sql(duration_secs),
                now_ms.into(),
                shop_id.into(),
                file_id.into(),
                expected_version.into(),
            ],
        )
    }

    pub fn soft_delete_stmt(shop_id: &ShopId, file_id: &FileId, now_ms: i64) -> SqlStmt {
        SqlStmt::new(
            "UPDATE file_uploads
             SET status = 'DELETED', available = 0, deleted_at_ms = ?, updated_at_ms = ?, version = version + 1
             WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL",
            vec![now_ms.into(), now_ms.into(), shop_id.into(), file_id.into()],
        )
    }
}

fn parse_file_row(row: &Map<String, Value>) -> Result<FileRecordDto, EngineError> {
    let id = row_typed_id(row, "id")?;
    let shop_id = row_typed_id(row, "shop_id")?;
    let object_key = row_str(row, "object_key")?;
    let file_name = row_str(row, "file_name")?;
    let mime_type = row_str(row, "mime_type")?;
    let purpose = FilePurpose::parse(&row_str(row, "purpose")?)?;
    let access = FileAccess::parse(&row_str(row, "access")?)?;
    let status = FileStatus::parse(&row_str(row, "status")?)?;
    let available = row_bool(row, "available")?;
    let size_bytes = row_i64(row, "size_bytes")?;
    let sha256_hex = row_opt_str(row, "sha256_hex").unwrap_or_default();
    let url = row_str(row, "public_url")?;
    let seo_slug = row_opt_str(row, "seo_slug");
    let width_px = row_opt_i64(row, "width_px").and_then(|v| u32::try_from(v).ok());
    let height_px = row_opt_i64(row, "height_px").and_then(|v| u32::try_from(v).ok());
    let duration_secs = row_opt_i64(row, "duration_secs").and_then(|v| u32::try_from(v).ok());
    let provider_id = row_str(row, "provider_id")?;
    let metadata = row_json_map(row, "metadata_json")?;
    let version = row_i64(row, "version")?;
    let created_at_ms = row_i64(row, "created_at_ms")?;
    let updated_at_ms = row_i64(row, "updated_at_ms")?;
    let deleted_at_ms = row_opt_i64(row, "deleted_at_ms");

    Ok(FileRecordDto {
        id,
        shop_id,
        object_key,
        file_name,
        mime_type,
        purpose,
        access,
        status,
        available,
        size_bytes,
        sha256_hex,
        url,
        seo_slug,
        width_px,
        height_px,
        duration_secs,
        provider_id,
        metadata,
        version,
        created_at_ms,
        updated_at_ms,
        deleted_at_ms,
    })
}

fn opt_text_sql(val: Option<&str>) -> SqlValue {
    match val {
        Some(s) => s.into(),
        None => SqlValue::Null,
    }
}

fn opt_u32_sql(val: Option<u32>) -> SqlValue {
    match val {
        Some(v) => i64::from(v).into(),
        None => SqlValue::Null,
    }
}

fn opt_i64_sql(val: Option<i64>) -> SqlValue {
    match val {
        Some(v) => v.into(),
        None => SqlValue::Null,
    }
}

fn escape_like_pattern(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '\\' | '%' | '_' => {
                out.push('\\');
                out.push(ch);
            }
            _ => out.push(ch),
        }
    }
    out
}
